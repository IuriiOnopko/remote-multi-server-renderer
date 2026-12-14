use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::job::progress::Progress;
use crate::job::spec::{Format, Spec};
use crate::network::pack;
use crate::raytracer::render::to_rgb;
use crate::raytracer::threads;
use crate::raytracer::trace::{Job, pixel_color};

const USAGE: &str = "usage: raytracer job <job file> <output file> [progress file]
the scene file a job names is looked for in RENDER_FILES (the render server's files folder), or here";

// same as trace.rs: most pixels a render thread takes at a time
const CHUNK: usize = 64;

// raytracer job <data> <output> [progress], what a render server runs (its run_command).
// back comes the exit code: 0 rendered, 1 couldn't write the output, 2 a bad job file, scene file or
// arguments. everything printed ends up in the job's log on the server
pub fn main(args: &[String]) -> i32 {
  let (data, output, progress) = match args {
    [data, output] => (data, output, None),
    [data, output, progress] => (data, output, Some(PathBuf::from(progress))),
    _ => {
      eprintln!("{USAGE}");
      return 2;
    }
  };
  let files = std::env::var_os("RENDER_FILES").map_or_else(|| PathBuf::from("."), PathBuf::from);
  match run(data, output, progress, &files) {
    Ok(()) => 0,
    Err((code, e)) => {
      eprintln!("raytracer: {e}");
      code
    }
  }
}

pub fn run(data: &str, output: &str, progress: Option<PathBuf>, files: &Path) -> Result<(), (i32, String)> {
  let text = fs::read_to_string(data).map_err(|e| (2, format!("can't read {data}: {e}")))?;
  let spec = Spec::parse(&text).map_err(|e| (2, e))?;
  let (width, height) = (spec.width(), spec.height());
  let pixels = spec.pixels();
  let threads = spec.threads.unwrap_or_else(threads::core_count);
  let what = if spec.probe { "the benchmark scene (probe)".to_string() } else { spec.scene_file.clone().unwrap_or_default() };
  let order = spec.seed.map_or("row by row".to_string(), |seed| format!("shuffled by seed {seed}"));
  let n = spec.n();
  println!("{what} at {width}x{height}, {n}x{n} samples: {} pixels from {} of the order ({order}), {threads} threads",
    pixels.len(), spec.start);

  // loading -> rendering -> writing -> done, each one in the progress file as it starts
  let progress = Progress::new(progress, pixels.len() as u64, threads);
  let start = Instant::now();
  let job = spec.load(files).map_err(|e| (2, e))?;
  println!("scene ready in {:.2} s: {} shapes, {} lights, {} area lights", start.elapsed().as_secs_f64(),
    job.scene.shapes().len(), job.scene.lights().len(), job.scene.area_lights().len());

  progress.rendering();
  let rgb = render_pixels(&job, &pixels, threads, &progress);
  let secs = progress.render_secs();
  println!("rendered in {secs:.2} s, {:.0} pixels/s", pixels.len() as f64 / secs.max(1e-6));

  progress.writing();
  let written = match spec.format {
    Format::Rgb => fs::write(output, &rgb).map_err(|e| e.to_string()),
    Format::Png => {
      // y counts from the bottom like the film, the image's rows from the top
      let mut image = image::RgbImage::new(width, height);
      for (k, &i) in pixels.iter().enumerate() {
        image.put_pixel(i % width, height - 1 - i / width, image::Rgb([rgb[3 * k], rgb[3 * k + 1], rgb[3 * k + 2]]));
      }
      image.save_with_format(output, image::ImageFormat::Png).map_err(|e| e.to_string())
    }
    Format::Packed => fs::write(output, pack::pack(&pixels, &rgb)).map_err(|e| e.to_string()),
  };
  written.map_err(|e| (1, format!("can't write {output}: {e}")))?;
  progress.done();
  println!("wrote {output} ({} bytes), {:.2} s in all", fs::metadata(output).map_or(0, |m| m.len()), start.elapsed().as_secs_f64());
  Ok(())
}

// trace::render_pixels, counting the finished pixels into the progress file as it goes. every pixel
// is pixel_color of its own x, y, so the colors are the same however the pixels are shared out
fn render_pixels(job: &Job, pixels: &[u32], threads: usize, progress: &Progress) -> Vec<u8> {
  let mut rgb = vec![0u8; pixels.len() * 3];
  let chunk = (pixels.len() / (8 * threads.max(1))).clamp(1, CHUNK);
  let chunks = rgb.chunks_mut(chunk * 3).zip(pixels.chunks(chunk));
  threads::for_each_row_on(threads, chunks, |_, (out, chunk)| {
    for (k, &i) in chunk.iter().enumerate() {
      let c = pixel_color(&job.scene, &job.camera, i % job.width, i / job.width, job.width, job.height, job.n);
      let (r, g, b) = to_rgb(c);
      out[3 * k..3 * k + 3].copy_from_slice(&[r, g, b]);
    }
    progress.add(chunk.len());
  });
  rgb
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;
  use crate::job::spec::hex;
  use crate::network::wire::Writer;
  use crate::raytracer::sampler::pixel_order;
  use crate::raytracer::trace;
  use crate::scenes;

  /// Creates a temporary folder laid out like a job's folder on a render server: the job file as `data`, next
  /// to a `files` folder holding the benchmark scene encoded the way the farm sends it.
  fn job_folder(test: &str, job: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("raytracer-{}-{test}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("files")).unwrap();
    fs::write(dir.join("files/scene-1.bin"), scenes::benchmark().scene.encode()).unwrap();
    fs::write(dir.join("data"), job).unwrap();
    dir
  }

  /// Runs the job in `dir` the way `raytracer job DATA OUTPUT PROGRESS` does, with its `files` folder standing
  /// in for `RENDER_FILES`.
  fn run_in(dir: &Path) -> Result<(), (i32, String)> {
    let path = |name: &str| dir.join(name).to_str().unwrap().to_string();
    run(&path("data"), &path("output"), Some(dir.join("progress")), &dir.join("files"))
  }

  /// The job file for `count` pixels of the benchmark scene, starting at `start` in the farm's pixel order,
  /// written the way `network/hub.rs` writes it.
  fn task(start: u32, count: u32, format: &str) -> String {
    let job = scenes::benchmark();
    let mut w = Writer::new();
    job.camera.encode(&mut w);
    format!(r#"{{"scene_file": "scene-1.bin", "camera": "{}", "width": {}, "height": {}, "n": {}, "seed": 9, "start": {start}, "count": {count}, "threads": 2, "format": "{format}"}}"#,
      hex(&w.bytes), job.width, job.height, job.n)
  }

  /// A job for a slice of the farm's shuffled pixel order must write exactly the bytes a farm server renders
  /// for the same task, and its progress file must end in the done phase with every pixel counted.
  #[test]
  fn task_renders_the_farms_pixels_bit_for_bit() {
    let dir = job_folder("task", &task(100, 500, "rgb"));
    run_in(&dir).unwrap();

    // The bytes a server on the farm's own protocol (server.rs) renders for the same task.
    let job = scenes::benchmark();
    let order = pixel_order(job.width * job.height, 9);
    let expected = trace::render_pixels(&job.scene, &job.camera, job.width, job.height, job.n, &order[100..600], 2);
    assert!(fs::read(dir.join("output")).unwrap() == expected);

    let progress: serde_json::Value = serde_json::from_str(&fs::read_to_string(dir.join("progress")).unwrap()).unwrap();
    assert_eq!(progress["phase"], "done");
    assert_eq!((progress["done"].as_u64(), progress["total"].as_u64()), (Some(500), Some(500)));
    assert_eq!(progress["percent"], 100.0);
    assert_eq!(progress["threads"], 2);
  }

  /// With the `packed` format the output must be smaller than the raw pixels and unpack, with the task's own
  /// slice of the pixel order, to exactly the farm's pixels.
  #[test]
  fn packed_task_unpacks_to_the_farms_pixels() {
    let dir = job_folder("packed", &task(100, 500, "packed"));
    run_in(&dir).unwrap();
    let job = scenes::benchmark();
    let order = pixel_order(job.width * job.height, 9);
    let expected = trace::render_pixels(&job.scene, &job.camera, job.width, job.height, job.n, &order[100..600], 2);
    let packed = fs::read(dir.join("output")).unwrap();
    assert!(packed.len() < expected.len());
    assert!(pack::unpack(&order[100..600], &packed).unwrap() == expected);
  }

  /// A probe job needs no scene file and renders the whole benchmark scene, three bytes for each pixel.
  #[test]
  fn probe_renders_the_benchmark() {
    let dir = job_folder("probe", r#"{"probe": true}"#);
    run_in(&dir).unwrap();
    let job = scenes::benchmark();
    assert_eq!(fs::read(dir.join("output")).unwrap().len() as u32, job.width * job.height * 3);
  }

  /// A png job writes the full frame as a viewable image. One pixel is compared with the plain render, which
  /// also checks that rows are flipped the same way `film.rs` flips them.
  #[test]
  fn png_job_is_the_whole_image() {
    let dir = job_folder("png", &task(0, 3072, "png"));
    run_in(&dir).unwrap();

    let bytes = fs::read(dir.join("output")).unwrap();
    assert!(bytes.starts_with(b"\x89PNG"));
    let image = image::load_from_memory(&bytes).unwrap().to_rgb8(); // The output has no extension, so decode from memory.
    let job = scenes::benchmark();
    assert_eq!((image.width(), image.height()), (job.width, job.height));
    // The plain render of the same scene; film.rs counts y from the bottom, hence the flip below.
    let all: Vec<u32> = (0..job.width * job.height).collect();
    let rgb = trace::render_pixels(&job.scene, &job.camera, job.width, job.height, job.n, &all, 2);
    let (x, y) = (10, 5); // Film coordinates, with y counted from the bottom.
    let k = 3 * (x + y * job.width) as usize;
    assert_eq!(image.get_pixel(x, job.height - 1 - y).0, [rgb[k], rgb[k + 1], rgb[k + 2]]);
  }

  /// Jobs that can't run exit with code 2 and a reason, and write no output: a job file that isn't JSON, a
  /// scene file that isn't there, and a command line with the wrong number of arguments.
  #[test]
  fn bad_jobs_are_exit_code_2() {
    let dir = job_folder("bad", "pretend this is a scene");
    let (code, e) = run_in(&dir).unwrap_err();
    assert_eq!(code, 2);
    assert!(e.contains("job file"), "{e}");
    assert!(!dir.join("output").exists());

    let dir = job_folder("no-scene", &task(0, 10, "rgb").replace("scene-1.bin", "scene-2.bin"));
    let (code, e) = run_in(&dir).unwrap_err();
    assert_eq!(code, 2);
    assert!(e.contains("can't read the scene file"), "{e}");

    assert_eq!(main(&["only-one-argument".to_string()]), 2);
  }
}
