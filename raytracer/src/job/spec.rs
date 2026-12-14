use std::fs;
use std::path::Path;

use serde::Deserialize;

use crate::network::delta;
use crate::network::protocol::{MAX_N, MAX_PIXELS};
use crate::network::wire::Reader;
use crate::raytracer::camera::Camera;
use crate::raytracer::sampler::pixel_order;
use crate::raytracer::scene::Scene;
use crate::raytracer::trace::Job;
use crate::scenes;

// the job file, the data the hub sent, as JSON. one task of the render farm, as network/hub.rs writes it:
//   {"scene_file": "scene-1a2b3c4d5e6f7081.bin", "camera": "0000c03f...", "width": 1024, "height": 768,
//    "n": 6, "seed": 1592852481, "start": 1200, "count": 5000, "format": "packed"}
// or the probe's sample task, the benchmark scene that's built in: {"probe": true}
// small, or a bigger one with "size": 1 or 2 (scenes::PROBES)
#[derive(Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)] // a typo is an error, not a silent default
pub struct Spec {
  #[serde(default)]
  pub probe: bool,                // the sample task (scenes::benchmark), nothing else goes with it
  #[serde(default)]
  pub size: usize,                // which probe, 0 (small) to 2 (large)
  pub scene_file: Option<String>, // the scene (Scene::encode) in RENDER_FILES, the farm sends it once
  pub patch_files: Option<Vec<String>>, // patches applied to it in order (delta.rs), also in RENDER_FILES
  pub camera: Option<String>,     // Camera::encode in hex, so the server's rays are the client's bit for bit
  pub width: Option<u32>,
  pub height: Option<u32>,
  pub n: Option<u32>,             // n x n samples per pixel, 1 if left out
  #[serde(default)]
  pub start: u32,                 // first pixel of the order this job renders
  pub count: Option<u32>,         // how many, the rest of the image if left out
  pub seed: Option<u64>,          // shuffles the order like the farm's (sampler::pixel_order), row by row if left out
  pub threads: Option<usize>,     // every core if left out
  #[serde(default)]
  pub format: Format,
}

// what goes in the output file
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Format {
  #[default]
  Rgb, // 3 bytes a pixel, in the job's order: what the farm puts back together
  Png, // the whole image, pixels outside the job left black: for looking at
  Packed, // rgb sorted by position and deflated (network/pack.rs): what the relays ask for
}

impl Spec {
  pub fn parse(text: &str) -> Result<Spec, String> {
    let spec: Spec = serde_json::from_str(text).map_err(|e| format!("job file: {e}"))?;
    spec.check()?;
    Ok(spec)
  }

  fn check(&self) -> Result<(), String> {
    if self.probe {
      let alone = self.scene_file.is_none() && self.camera.is_none() && self.width.is_none() && self.height.is_none()
        && self.n.is_none() && self.start == 0 && self.count.is_none() && self.seed.is_none()
        && self.patch_files.is_none();
      if !alone {
        return Err("a probe renders the benchmark scene, it takes only size, threads and format".into());
      }
      if self.size >= scenes::PROBES.len() {
        return Err(format!("size should be 0 to {}, got {}", scenes::PROBES.len() - 1, self.size));
      }
    } else {
      let file = self.scene_file.as_deref().ok_or("scene_file is missing (or \"probe\": true)")?;
      let ok = (1..=64).contains(&file.len()) && !file.starts_with('.')
        && file.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c == b'.');
      if !ok {
        return Err(format!("scene_file should be a file's name in RENDER_FILES, got {file:?}"));
      }
      // a patch file's name is checked like the scene file's
      if let Some(patch) = self.patch_files.iter().flatten().find(|p| !plain_name(p)) {
        return Err(format!("patch_files should be files' names in RENDER_FILES, got {patch:?}"));
      }
      if self.camera.is_none() || self.width.is_none() || self.height.is_none() {
        return Err("a job needs scene_file, camera, width and height".into());
      }
      if self.size != 0 {
        return Err("size is only for a probe".into());
      }
    }
    let total = self.width() as u64 * self.height() as u64;
    if total == 0 || total > MAX_PIXELS as u64 {
      return Err(format!("{}x{} should be 1 to {MAX_PIXELS} pixels", self.width(), self.height()));
    }
    if !(1..=MAX_N).contains(&self.n()) {
      return Err(format!("n should be 1 to {MAX_N}, got {}", self.n()));
    }
    if self.start as u64 + self.count() as u64 > total || self.count() == 0 {
      return Err(format!("start {} + count {} should be inside the image's {total} pixels", self.start, self.count()));
    }
    if self.threads == Some(0) {
      return Err("threads should be at least 1".into());
    }
    Ok(())
  }

  pub fn width(&self) -> u32 {
    if self.probe { scenes::probe(self.size).width } else { self.width.unwrap_or(0) }
  }

  pub fn height(&self) -> u32 {
    if self.probe { scenes::probe(self.size).height } else { self.height.unwrap_or(0) }
  }

  pub fn n(&self) -> u32 {
    if self.probe { scenes::probe(self.size).n } else { self.n.unwrap_or(1) }
  }

  pub fn total(&self) -> u32 {
    self.width() * self.height()
  }

  pub fn count(&self) -> u32 {
    self.count.unwrap_or(self.total().saturating_sub(self.start))
  }

  // pixel indices this job renders, x + y * width with y from the bottom (the film's s,t)
  pub fn pixels(&self) -> Vec<u32> {
    let order = match self.seed {
      Some(seed) => pixel_order(self.total(), seed), // the same order the farm built (farm.rs, server.rs)
      None => (0..self.total()).collect(),
    };
    order[self.start as usize..(self.start + self.count()) as usize].to_vec()
  }

  // the scene, the camera, the size and n: the benchmark for a probe, the scene file and the camera
  // for a task. `files` is where the scene file is (RENDER_FILES)
  pub fn load(&self, files: &Path) -> Result<Job, String> {
    if self.probe {
      return Ok(scenes::probe(self.size));
    }
    let name = self.scene_file.as_deref().unwrap_or_default();
    let path = files.join(name);
    let bytes = fs::read(&path).map_err(|e| format!("can't read the scene file {}: {e}", path.display()))?;
    // the patches on top, each one checked against the scene it's for and the scene it makes
    let mut bytes = bytes;
    for patch in self.patch_files.iter().flatten() {
      let path = files.join(patch);
      let patch_bytes = fs::read(&path).map_err(|e| format!("can't read the patch file {}: {e}", path.display()))?;
      bytes = delta::apply(&bytes, &patch_bytes).map_err(|e| format!("patch file {patch}: {e}"))?;
    }
    let scene = Scene::decode(&bytes).map_err(|e| format!("scene file {name}: {e}"))?;
    let camera_bytes = unhex(self.camera.as_deref().unwrap_or_default())?;
    let mut reader = Reader::new(&camera_bytes);
    let camera = Camera::decode(&mut reader).and_then(|camera| reader.finish().map(|()| camera))
      .map_err(|e| format!("camera: {e}"))?;
    Ok(Job { scene, camera, width: self.width(), height: self.height(), n: self.n() })
  }
}

// a file's name in RENDER_FILES, with nothing that could reach outside it (as scene_file's check)
fn plain_name(file: &str) -> bool {
  (1..=64).contains(&file.len()) && !file.starts_with('.')
    && file.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c == b'.')
}

// bytes -> "00ff..", the camera's wire form in the job file
pub fn hex(bytes: &[u8]) -> String {
  bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(text: &str) -> Result<Vec<u8>, String> {
  if text.len() % 2 != 0 || !text.bytes().all(|c| c.is_ascii_hexdigit()) {
    return Err(format!("camera should be hex digits, got {} characters", text.len()));
  }
  Ok((0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect())
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;
  use crate::network::wire::Writer;

  /// The benchmark camera, encoded with `Camera::encode` and written as hex, the way a job file carries it.
  fn camera_hex() -> String {
    let mut w = Writer::new();
    scenes::benchmark().camera.encode(&mut w);
    hex(&w.bytes)
  }

  /// A minimal job file for a 40 x 30 image through the benchmark camera; `fields` is added inside the JSON
  /// object.
  fn task(fields: &str) -> String {
    format!(r#"{{"scene_file": "scene-1.bin", "camera": "{}", "width": 40, "height": 30{fields}}}"#, camera_hex())
  }

  /// A probe needs only `probe: true`, which is the small one, and `size` picks a bigger one. Width, height, sample
  /// count and pixel count come from that probe's benchmark scene, the format defaults to raw rgb, and the pixels
  /// go row by row instead of in shuffled order.
  #[test]
  fn a_probe_needs_nothing_else() {
    let spec = Spec::parse(r#"{"probe": true}"#).unwrap();
    let bench = scenes::benchmark();
    assert_eq!((spec.width(), spec.height(), spec.n(), spec.count()), (bench.width, bench.height, bench.n, bench.width * bench.height));
    assert_eq!(spec.format, Format::Rgb);
    assert_eq!(spec.pixels()[..3], [0, 1, 2]); // Row by row, not shuffled.

    let large = Spec::parse(r#"{"probe": true, "size": 2}"#).unwrap();
    let bench = scenes::probe(2);
    assert_eq!((large.width(), large.height(), large.n(), large.count()), (bench.width, bench.height, bench.n, bench.width * bench.height));
    assert_eq!(large.load(Path::new("")).unwrap().width, bench.width);
  }

  /// A task's pixels are the slice `start..start + count` of the shuffled order that the farm and its servers
  /// build from the same seed.
  #[test]
  fn a_task_is_a_slice_of_the_farms_order() {
    let spec = Spec::parse(&task(r#", "n": 3, "seed": 7, "start": 100, "count": 50, "format": "png""#)).unwrap();
    assert_eq!((spec.n(), spec.total(), spec.format), (3, 1200, Format::Png));
    assert_eq!(spec.pixels(), pixel_order(1200, 7)[100..150]); // The order farm.rs and server.rs build from the seed.
  }

  /// `hex` and `unhex` undo each other, and `unhex` rejects strings of odd length and characters that aren't
  /// hex.
  #[test]
  fn hex_goes_both_ways() {
    assert_eq!(hex(&[0, 15, 255]), "000fff");
    assert_eq!(unhex("000fff").unwrap(), [0, 15, 255]);
    assert!(unhex("abc").is_err() && unhex("zz").is_err());
  }

  /// Each way a job file can be wrong is rejected with a message that names the problem: missing or unknown
  /// fields, values out of range, a probe size past the large one or on a task, pixels outside the image, an
  /// unknown format, a scene file name that could reach outside `RENDER_FILES`, and text that isn't JSON.
  #[test]
  fn bad_job_files_say_why() {
    for (text, why) in [
      (r#"{"width": 10}"#.to_string(), "scene_file is missing"),
      (r#"{"probe": true, "width": 10}"#.to_string(), "only size, threads and format"),
      (r#"{"probe": true, "size": 3}"#.to_string(), "size should be 0 to 2"),
      (task(r#", "size": 1"#), "size is only for a probe"),
      (task(r#", "colour": 3"#), "unknown field `colour`"),
      (task(r#", "n": 17"#), "n should be 1 to 16"),
      (task(r#", "start": 1190, "count": 20"#), "inside the image"),
      (task(r#", "threads": 0"#), "at least 1"),
      (task(r#", "format": "jpg""#), "unknown variant"),
      (task("").replace("scene-1.bin", "../etc/passwd"), "a file's name"),
      (task("").replace(r#""width": 40, "#, ""), "needs scene_file, camera, width and height"),
      ("pretend this is a scene".to_string(), "job file"),
    ] {
      let e = Spec::parse(&text).unwrap_err();
      assert!(e.contains(why), "{text}: {e}");
    }
  }

  /// Patch files named in a job are applied in order on top of the scene file and give exactly the changed
  /// scene. A patch name that would leave `RENDER_FILES` is rejected, so is `patch_files` on a probe, and a
  /// damaged patch file fails to load with a message that names it.
  #[test]
  fn patch_files_go_on_top_of_the_scene_file() {
    let dir = std::env::temp_dir().join(format!("raytracer-spec-patch-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut job = scenes::benchmark();
    let base = job.scene.encode();
    job.scene.shape_mut(2).transform_mut().set_translate(glam::Vec3::new(1.5, 0.5, 0.0));
    let patch = delta::diff(&base, &job.scene.encode()).unwrap().patch;
    fs::write(dir.join("scene-1.bin"), &base).unwrap();
    fs::write(dir.join("patch-2.bin"), &patch).unwrap();

    let text = task(r#", "patch_files": ["patch-2.bin"]"#);
    let loaded = Spec::parse(&text).unwrap().load(&dir).unwrap();
    assert!(loaded.scene.encode() == job.scene.encode());

    assert!(Spec::parse(&text.replace("patch-2.bin", "../patch-2.bin")).is_err());
    assert!(Spec::parse(r#"{"probe": true, "patch_files": []}"#).is_err());
    fs::write(dir.join("patch-2.bin"), &patch[..patch.len() - 1]).unwrap();
    assert!(Spec::parse(&text).unwrap().load(&dir).err().unwrap().contains("patch file patch-2.bin"));
    fs::remove_dir_all(&dir).ok();
  }
}
