use glam::{Vec2, Vec3};

use crate::raytracer::camera::Camera;
use crate::raytracer::film::Film;
use crate::raytracer::material::shade_pixel;
use crate::raytracer::ray::Ray;
use crate::raytracer::render::{EPS, to_rgb};
use crate::raytracer::sampler::{Rng, jittered, pixel_seed, shuffle};
use crate::raytracer::scene::Scene;
use crate::raytracer::shape::Hit;
use crate::raytracer::threads;

// the final project's renderer: Option D (soft shadows, depth of field, glossy reflection) is
// distribution ray tracing. every pixel averages n x n rays, and each ray picks its own
// point on the lens, on the area lights and around the mirror direction

// mirror bounces before a ray gives up, lecture 9 slide 17 ("a handful of bounces (5-10) is plenty")
// will use more since distributing anyways
pub const MAX_DEPTH: u32 = 16;

// most pixels a render thread takes at a time. a task is cut into at least 8 chunks per thread, so one
// chunk stuck on a slow core can't hold the whole task up for long
const CHUNK: usize = 64;

// everything needed to render one image, on this machine or on the render servers
pub struct Job {
  pub scene: Scene,
  pub camera: Camera,
  pub width: u32,
  pub height: u32,
  pub n: u32, // n x n samples per pixel
}

// the shuffled samples a viewing ray carries down into color(), both in the unit square
pub struct Sample {
  pub light: Vec2, // where on each area light its shadow ray aims
  pub gloss: Vec2, // how far the mirror direction is pushed
}

// lecture 9 slide 14
fn reflect(d: Vec3, n: Vec3) -> Vec3 {
  d - 2.0 * d.dot(n) * n
}

// two unit vectors perpendicular to w and to each other
fn basis(w: Vec3) -> (Vec3, Vec3) {
  // t = w with its smallest component set to 1, so t can't be parallel to w
  let mut t = w;
  let a = w.abs();
  if a.x <= a.y && a.x <= a.z {
    t.x = 1.0;
  } else if a.y <= a.z {
    t.y = 1.0;
  } else {
    t.z = 1.0;
  }
  let u = t.cross(w).normalize();
  let v = w.cross(u);
  (u, v)
}

// glossy reflection: r' = r + ξ u + ξ' v with ξ and ξ' in [-a/2, a/2]
fn glossy(r: Vec3, n: Vec3, a: f32, s: Vec2) -> Vec3 {
  if a == 0.0 {
    return r; // perfect mirror
  }
  let (u, v) = basis(r);
  let pushed = (r + (s.x - 0.5) * a * u + (s.y - 0.5) * a * v).normalize();
  if pushed.dot(n) > 0.0 { pushed } else { r } // pushed under the surface -> keep the mirror direction
}

// soft shadows implementation. An area light is a point light at r = c + ξ1 a + ξ2 b, with a different r for
// every sample (created by different random ξ nums in pixel-color). The rest is the inside of shade_pixel's light loop (from lecture 9)
fn area_lights(scene: &Scene, ray: &Ray, hit: &Hit, s: Vec2) -> Vec3 {
  let m = hit.material;
  let v = -ray.get_direction();
  let mut color = Vec3::ZERO;

  for light in scene.area_lights() {
    let to_light = light.point(s) - hit.p;
    let t_light = to_light.length();
    let l = to_light / t_light;
    if scene.any_hit(&Ray::new(hit.p, l), EPS, t_light) { continue; } // this point of the light is blocked

    let h = (v + l).normalize();
    color += hit.k_d * light.i * hit.n.dot(l).max(0.0);
    color += m.k_s * light.i * hit.n.dot(h).max(0.0).powf(m.p);
  }
  color
}

// color(ray, depth) from lecture 9 slide 20: local shading, then k_m * color(reflection ray)
pub fn color(scene: &Scene, ray: &Ray, depth: u32, sample: &Sample) -> Vec3 {
  let hit = match scene.nearest_hit(ray, EPS, f32::INFINITY) {
    Some(hit) => hit,
    None => return scene.background(),
  };

  // point lights (hard shadows) + area lights (soft shadows)
  let mut l = shade_pixel(scene, ray, &hit) + area_lights(scene, ray, &hit, sample.light);

  let k_m = hit.mirror.k_m;
  if k_m != Vec3::ZERO && depth < MAX_DEPTH {
    let r = reflect(ray.get_direction(), hit.n);
    let r = glossy(r, hit.n, hit.mirror.a, sample.gloss);
    l += k_m * color(scene, &Ray::new(hit.p, r), depth + 1, sample);
  }
  l
}

// one pixel with n x n jittered points in the pixel, each paired with a light, a lens
// and a gloss sample. those three arrays are shuffled so the patterns don't line up with each other.
// x, y are film coordinates (0, 0 bottom left), like render.rs
pub fn pixel_color(scene: &Scene, camera: &Camera, x: u32, y: u32, width: u32, height: u32, n: u32) -> Vec3 {
  // 1 sample is basically stage 4's renderer, meaning through the pixel center, from the middle of the lens, aimed at
  // the middle of each area light, with a sharp mirror
  if n <= 1 {
    let mid = Vec2::splat(0.5);
    let ray = camera.ray_lens((x as f32 + 0.5) / width as f32, (y as f32 + 0.5) / height as f32, mid);
    return color(scene, &ray, 0, &Sample { light: mid, gloss: mid }).clamp(Vec3::ZERO, Vec3::ONE);
  }

  let mut rng = Rng::new(pixel_seed(x, y));
  let pixel = jittered(n, &mut rng);
  let mut light = jittered(n, &mut rng);
  let mut lens = jittered(n, &mut rng);
  let mut gloss = jittered(n, &mut rng);
  shuffle(&mut light, &mut rng);
  shuffle(&mut lens, &mut rng);
  shuffle(&mut gloss, &mut rng);

  let mut sum = Vec3::ZERO;
  for k in 0..pixel.len() {
    let s = (x as f32 + pixel[k].x) / width as f32;
    let t = (y as f32 + pixel[k].y) / height as f32;
    let ray = camera.ray_lens(s, t, lens[k]);
    // every sample is clamped like a stage 4 pixel, then averaged
    sum += color(scene, &ray, 0, &Sample { light: light[k], gloss: gloss[k] }).clamp(Vec3::ZERO, Vec3::ONE);
  }
  sum / pixel.len() as f32
}

// colors for a list of pixel indices (x + y * width), 3 bytes each in the same order, shared out
// between threads. a render server calls this for every task it gets
pub fn render_pixels(scene: &Scene, camera: &Camera, width: u32, height: u32, n: u32, pixels: &[u32], threads: usize) -> Vec<u8> {
  let mut rgb = vec![0u8; pixels.len() * 3];
  let chunk = (pixels.len() / (8 * threads.max(1))).clamp(1, CHUNK);
  let chunks = rgb.chunks_mut(chunk * 3).zip(pixels.chunks(chunk));
  threads::for_each_row_on(threads, chunks, |_, (out, chunk)| {
    for (k, &i) in chunk.iter().enumerate() {
      let c = pixel_color(scene, camera, i % width, i / width, width, height, n);
      let (r, g, b) = to_rgb(c);
      out[3 * k..3 * k + 3].copy_from_slice(&[r, g, b]);
    }
  });
  rgb
}

// a whole image on this machine (the plain cargo run renders the final images like this)
pub fn render_image(job: &Job, threads: usize) -> Film {
  let pixels: Vec<u32> = (0..job.width * job.height).collect();
  let rgb = render_pixels(&job.scene, &job.camera, job.width, job.height, job.n, &pixels, threads);
  let mut film = Film::new(job.width, job.height);
  for (i, c) in rgb.chunks(3).enumerate() {
    let i = i as u32;
    film.set_pixel(i % job.width, i / job.width, (c[0], c[1], c[2]));
  }
  film
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;
  use crate::raytracer::light::{AreaLight, Light};
  use crate::raytracer::material::{Material, Mirror};
  use crate::raytracer::plane::Plane;
  use crate::raytracer::render;
  use crate::raytracer::sphere::Sphere;

  /// Asserts that two vectors are equal to within 1e-4 in every component.
  fn assert_vec3_eq(a: Vec3, b: Vec3) {
    const EPSILON: f32 = 1e-4;
    assert!(a.abs_diff_eq(b, EPSILON), "expected {} to equal {} (within {})", a, b, EPSILON);
  }

  /// A material with only a diffuse color, no specular highlight.
  fn matte(k_d: Vec3) -> Material {
    Material { k_d, k_s: Vec3::ZERO, p: 1.0 }
  }

  /// A sample in the middle of the square for both the light and the gloss, so results come out without jitter.
  const MID: Sample = Sample { light: Vec2::splat(0.5), gloss: Vec2::splat(0.5) };

  /// A ground plane, a red ball on it and one point light: image 1 in miniature.
  fn small_scene() -> Scene {
    let mut scene = Scene::new();
    scene.add(Plane::new(Vec3::new(0.0, -1.0, 0.0), Vec3::Y, matte(Vec3::splat(0.5))));
    scene.add(Sphere::new(Vec3::ZERO, 1.0, Material { k_d: Vec3::new(0.8, 0.15, 0.15), k_s: Vec3::splat(0.5), p: 50.0 }));
    scene.add_light(Light { pos: Vec3::new(-5.0, 10.0, 7.0), i: Vec3::splat(0.75) });
    scene
  }

  /// The scene as a 40 x 30 job with n x n samples per pixel, seen from above and in front.
  fn small_job(scene: Scene, n: u32) -> Job {
    let (width, height) = (40, 30);
    let camera = Camera::new(Vec3::new(0.0, 3.0, 6.0), Vec3::ZERO, Vec3::Y, 45.0, width as f32 / height as f32);
    Job { scene, camera, width, height, n }
  }

  /// The pixels of a rendered film. `Film` keeps its pixels private, so the film is saved as a png and read
  /// back.
  fn pixels_of(film: &Film, name: &str) -> Vec<u8> {
    let path = std::env::temp_dir().join(format!("cs116a-trace-{name}-{}.png", std::process::id()));
    film.save(path.to_str().unwrap()).unwrap();
    let image = image::open(&path).unwrap().to_rgb8().into_raw();
    std::fs::remove_file(&path).ok();
    image
  }

  /// `reflect` agrees with glam's own reflection and only flips the part of the direction along the normal.
  #[test]
  fn reflect_matches_glam_and_keeps_the_angle() {
    let d = Vec3::new(1.0, -1.0, 0.5).normalize();
    assert_vec3_eq(reflect(d, Vec3::Y), d.reflect(Vec3::Y));
    assert_vec3_eq(reflect(d, Vec3::Y), Vec3::new(d.x, -d.y, d.z));
  }

  /// `basis` gives two unit vectors perpendicular to `w` and to each other, for the axes and for directions
  /// that are nearly along one of them.
  #[test]
  fn basis_is_perpendicular_and_unit_for_any_direction() {
    for w in [Vec3::X, Vec3::Y, Vec3::Z, Vec3::new(1.0, 2.0, 3.0).normalize(), Vec3::new(-0.05, 0.0, -1.0).normalize()] {
      let (u, v) = basis(w);
      assert!(u.dot(w).abs() < 1e-5 && v.dot(w).abs() < 1e-5 && u.dot(v).abs() < 1e-5, "{w}");
      assert!((u.length() - 1.0).abs() < 1e-5 && (v.length() - 1.0).abs() < 1e-5, "{w}");
    }
  }

  /// With no blur (`a` = 0), or with the sample in the middle of the square, a glossy reflection goes exactly
  /// in the mirror direction.
  #[test]
  fn glossy_with_no_blur_or_the_middle_sample_is_the_mirror_direction() {
    let r = Vec3::new(0.25, 0.75, -0.5).normalize();
    assert_eq!(glossy(r, Vec3::Y, 0.0, Vec2::new(0.9, 0.1)), r);
    assert_vec3_eq(glossy(r, Vec3::Y, 0.5, Vec2::splat(0.5)), r);
  }

  /// A bigger `a` spreads glossy rays further from the mirror direction, and even a grazing mirror direction
  /// with the widest blur never sends a ray below the surface.
  #[test]
  fn glossy_spread_grows_with_a_and_stays_above_the_surface() {
    let r = Vec3::new(0.0, 1.0, -1.0).normalize();
    let corner = Vec2::new(0.95, 0.95);
    let small = glossy(r, Vec3::Y, 0.15, corner).angle_between(r);
    let big = glossy(r, Vec3::Y, 0.65, corner).angle_between(r);
    assert!(small > 0.0 && big > small, "{small} {big}");

    // A grazing mirror direction pushed hard: never under the surface.
    let grazing = Vec3::new(1.0, 0.05, 0.0).normalize();
    let mut rng = Rng::new(1);
    for _ in 0..200 {
      let g = glossy(grazing, Vec3::Y, 1.0, Vec2::new(rng.float(), rng.float()));
      assert!(g.dot(Vec3::Y) > 0.0);
    }
  }

  /// With one sample per pixel, the distribution ray tracer renders byte for byte the image stage 4's renderer
  /// makes, so Option D only adds to stage 4.
  #[test]
  fn one_sample_renders_exactly_like_stage_4() {
    let job = small_job(small_scene(), 1);
    let stage4 = render::render(&job.camera, &job.scene, job.width, job.height);
    assert_eq!(pixels_of(&render_image(&job, 4), "n1"), pixels_of(&stage4, "stage4"));
  }

  /// A pixel's color doesn't depend on which thread renders it or in what order, because every pixel seeds its
  /// own random numbers. That is what lets the farm split an image across machines.
  #[test]
  fn threads_and_pixel_order_do_not_change_a_pixel() {
    let job = small_job(small_scene(), 3);
    let all: Vec<u32> = (0..job.width * job.height).collect();
    let one_thread = render_pixels(&job.scene, &job.camera, job.width, job.height, job.n, &all, 1);
    // Backwards, on 5 threads: each pixel still gets its own random numbers.
    let backwards: Vec<u32> = all.iter().rev().copied().collect();
    let shuffled = render_pixels(&job.scene, &job.camera, job.width, job.height, job.n, &backwards, 5);
    for (k, &i) in backwards.iter().enumerate() {
      assert_eq!(&shuffled[3 * k..3 * k + 3], &one_thread[3 * i as usize..3 * i as usize + 3]);
    }
  }

  /// An area light shrunk to a point shades every hit exactly like a point light in the same spot, so area
  /// lights are a generalization of point lights.
  #[test]
  fn tiny_area_light_shades_like_the_point_light_at_its_center() {
    let point = small_scene();
    let mut area = Scene::new();
    area.add(Plane::new(Vec3::new(0.0, -1.0, 0.0), Vec3::Y, matte(Vec3::splat(0.5))));
    area.add(Sphere::new(Vec3::ZERO, 1.0, Material { k_d: Vec3::new(0.8, 0.15, 0.15), k_s: Vec3::splat(0.5), p: 50.0 }));
    // A zero-size square at the point light's position.
    area.add_area_light(AreaLight { c: Vec3::new(-5.0, 10.0, 7.0), a: Vec3::ZERO, b: Vec3::ZERO, i: Vec3::splat(0.75) });

    let eye = Vec3::new(0.0, 3.0, 6.0);
    for at in [Vec3::new(0.0, 1.0, 0.0), Vec3::new(1.5, -1.0, -1.5), Vec3::new(0.5, 0.5, 0.75)] {
      let ray = Ray::new(eye, at - eye);
      assert_vec3_eq(color(&area, &ray, 0, &MID), color(&point, &ray, 0, &MID));
    }
  }

  /// Under an area light, a ground point at the edge of a ball's shadow is lit by some samples and not by
  /// others (the penumbra), while a point straight under the ball is blocked for every sample (the umbra) and
  /// gets only ambient light.
  #[test]
  fn area_light_gives_a_penumbra_where_a_point_light_is_all_or_nothing() {
    // A ball 2 above the ground, and a square light 4 wide straight above it.
    let mut scene = Scene::new();
    scene.add(Plane::new(Vec3::ZERO, Vec3::Y, matte(Vec3::ONE)));
    scene.add(Sphere::new(Vec3::new(0.0, 2.0, 0.0), 1.0, matte(Vec3::ONE)));
    scene.add_area_light(AreaLight { c: Vec3::new(-2.0, 6.0, -2.0), a: Vec3::new(4.0, 0.0, 0.0), b: Vec3::new(0.0, 0.0, 4.0), i: Vec3::ONE });

    // A ground point at the edge of the shadow: some samples see the light, some don't.
    let eye = Vec3::new(0.0, 5.0, 8.0);
    let p = Vec3::new(1.25, 0.0, 0.0);
    let ray = Ray::new(eye, p - eye);
    let mut rng = Rng::new(3);
    let mut seen = Vec::new();
    for s in jittered(8, &mut rng) {
      seen.push(color(&scene, &ray, 0, &Sample { light: s, gloss: Vec2::splat(0.5) }).x);
    }
    let (lo, hi) = seen.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &c| (lo.min(c), hi.max(c)));
    assert!(lo < 0.15 && hi > 0.5, "lo {lo} hi {hi}"); // Ambient only for some samples, lit for others.

    // Straight under the ball every sample is blocked: the umbra.
    let under = Ray::new(eye, Vec3::ZERO - eye);
    for s in jittered(4, &mut rng) {
      assert_vec3_eq(color(&scene, &under, 0, &Sample { light: s, gloss: Vec2::splat(0.5) }), Vec3::ONE * crate::raytracer::material::I_A);
    }
  }

  /// A mirror adds `k_m` times the color it reflects: a black mirror floor with no lights shows exactly half of
  /// the sky it reflects.
  #[test]
  fn mirror_adds_k_m_times_what_it_reflects() {
    // A mirror floor facing up, seen from above at 45 degrees, reflects the sky (the background).
    let mut scene = Scene::new();
    scene.set_background(Vec3::new(0.25, 0.5, 0.75));
    let mut floor = Plane::new(Vec3::ZERO, Vec3::Y, matte(Vec3::ZERO));
    floor.set_mirror(Mirror { k_m: Vec3::splat(0.5), a: 0.0 });
    scene.add(floor);

    let ray = Ray::new(Vec3::new(0.0, 5.0, 5.0), Vec3::new(0.0, -1.0, -1.0));
    // Black floor and no lights: ambient is 0, so all that's left is the reflection.
    assert_vec3_eq(color(&scene, &ray, 0, &MID), 0.5 * Vec3::new(0.25, 0.5, 0.75));
  }

  /// A ray bouncing straight between two facing mirrors stops after `MAX_DEPTH` bounces instead of recursing
  /// forever. It never reaches the white sky, so the color is black.
  #[test]
  fn facing_mirrors_stop_after_max_depth() {
    // Two perfect mirrors facing each other, with a ray bouncing straight between them.
    let mut scene = Scene::new();
    scene.set_background(Vec3::ONE);
    for (y, n) in [(0.0, Vec3::Y), (4.0, -Vec3::Y)] {
      let mut mirror = Plane::new(Vec3::new(0.0, y, 0.0), n, matte(Vec3::ZERO));
      mirror.set_mirror(Mirror { k_m: Vec3::splat(0.5), a: 0.0 });
      scene.add(mirror);
    }
    // It returns at all (no stack overflow), and every bounce is black, so the sum is 0.
    let ray = Ray::new(Vec3::new(0.0, 2.0, 0.0), Vec3::Y);
    assert_vec3_eq(color(&scene, &ray, 0, &MID), Vec3::ZERO);
  }

  /// Supersampling anti-aliases: with one sample per pixel the edge of a white ball on black has only black and
  /// white pixels, while 16 samples give the edge pixels colors in between.
  #[test]
  fn more_samples_smooth_an_edge_into_in_between_colors() {
    // A flat white ball on black: k_d of 10 times the ambient 0.1 gives exactly 1. With one sample per
    // pixel every pixel is 0 or 255; 16 samples give the pixels on its edge a mix of the two.
    let mut scene = Scene::new();
    scene.set_background(Vec3::ZERO);
    scene.add(Sphere::new(Vec3::ZERO, 1.0, matte(Vec3::splat(10.0))));

    let colors = |n: u32| {
      let job = small_job(Scene::decode(&scene.encode()).unwrap(), n);
      let all: Vec<u32> = (0..job.width * job.height).collect();
      render_pixels(&job.scene, &job.camera, job.width, job.height, job.n, &all, 2)
    };
    let in_between = |rgb: &[u8]| rgb.chunks(3).filter(|c| c[0] != 0 && c[0] != 255).count();
    assert_eq!(in_between(&colors(1)), 0);
    assert!(in_between(&colors(4)) > 10, "{}", in_between(&colors(4)));
  }
}
