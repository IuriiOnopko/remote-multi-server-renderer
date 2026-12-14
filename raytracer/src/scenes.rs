use glam::Vec3;

use crate::raytracer::camera::Camera;
use crate::raytracer::light::{AreaLight, Light};
use crate::raytracer::material::{Material, Mirror};
use crate::raytracer::obj::load_obj;
use crate::raytracer::plane::Plane;
use crate::raytracer::scene::Scene;
use crate::raytracer::shape::Shape;
use crate::raytracer::sphere::Sphere;
use crate::raytracer::texture::Texture;
use crate::raytracer::trace::Job;
use crate::{BLUE, GREEN, GROUND, HEIGHT, LOW_I, RED, SPECULAR, STRONG_I, WIDTH, YELLOW};

// the final project's images (7-12) and the probe's benchmark scene. each one is a Job (scene,
// camera, image size, n x n samples per pixel), so it can be rendered here or on the render farm

// final scene by image number, with the file it's saved to
pub fn final_scene(number: u32) -> Option<(Job, &'static str)> {
  match number {
    7 => Some((soft_shadows(), "image7-soft-shadows.png")),
    8 => Some((glossy(), "image8-glossy.png")),
    9 => Some((depth_of_field(), "image9-depth-of-field.png")),
    10 => Some((everything(), "image10-final.png")),
    11 => Some((table(), "image11-table.png")),
    12 => Some((showcase(), "image12-showcase.png")),
    _ => None,
  }
}

fn aspect() -> f32 {
  WIDTH as f32 / HEIGHT as f32
}

fn matte(k_d: Vec3) -> Material {
  Material { k_d, k_s: Vec3::ZERO, p: 1.0 }
}

// level square area light, `size` wide, centered on `center`
fn square_light(center: Vec3, size: f32, i: Vec3) -> AreaLight {
  AreaLight { c: center - Vec3::new(size, 0.0, size) * 0.5, a: Vec3::new(size, 0.0, 0.0), b: Vec3::new(0.0, 0.0, size), i }
}

fn shiny(k_d: Vec3) -> Material {
  Material { k_d, k_s: SPECULAR, p: 100.0 }
}

// a ball with a mirror on top of its own color, a = 0 is a sharp mirror
fn mirror_ball(c: Vec3, r: f32, k_d: Vec3, k_m: Vec3, a: f32) -> Sphere {
  let mut ball = Sphere::new(c, r, Material { k_d, k_s: SPECULAR, p: 200.0 });
  ball.set_mirror(Mirror { k_m, a });
  ball
}

// ---------------- image 7: soft shadows ----------------
// image 2's spheres, but its two point lights are square area lights now, same intensity, centered where
// the point lights were. every shadow gets a soft edge (penumbra) around its dark middle (umbra)
pub fn soft_shadows() -> Job {
  let mut scene = Scene::new();
  scene.add(Plane::new(Vec3::new(0.0, -1.0, 0.0), Vec3::Y, matte(GROUND)));
  for (x, k_d) in [(-4.5, RED), (-1.5, GREEN), (1.5, BLUE), (4.5, YELLOW)] {
    scene.add(Sphere::new(Vec3::new(x, 0.0, 0.0), 1.0, Material { k_d, k_s: SPECULAR, p: 100.0 }));
  }

  // 4 wide where image 2's strong light was, 3 wide where its weak one was
  scene.add_area_light(square_light(Vec3::new(-5.0, 10.0, 7.0), 4.0, STRONG_I));
  scene.add_area_light(square_light(Vec3::new(10.0, 7.0, 5.0), 3.0, LOW_I));

  let camera = Camera::new(Vec3::new(0.0, 6.5, 10.5), Vec3::new(0.0, -0.5, -2.0), Vec3::Y, 45.0, aspect());
  Job { scene, camera, width: WIDTH, height: HEIGHT, n: 5 }
}

// ---------------- image 8: glossy reflection ----------------
// image 4's row, but the spheres change in glossiness instead of shininess: the same mirror coefficient,
// with the blur a going 0, 0.15, 0.35, 0.65 from left to right. big colored balls behind the camera
// (out of its view) give the mirrors something to show. more samples than image 7, the blurriest
// reflection is grainy with fewer
pub fn glossy() -> Job {
  let mut scene = Scene::new();
  scene.add(Plane::new(Vec3::new(0.0, -1.0, 0.0), Vec3::Y, matte(GROUND)));
  for (x, a) in [(-4.5, 0.0), (-1.5, 0.15), (1.5, 0.35), (4.5, 0.65)] {
    let mut ball = Sphere::new(Vec3::new(x, 0.0, 0.0), 1.0, Material { k_d: Vec3::splat(0.05), k_s: SPECULAR, p: 100.0 });
    ball.set_mirror(Mirror { k_m: Vec3::splat(0.85), a });
    scene.add(ball);
  }
  for (x, k_d) in [(-18.0, RED), (-6.0, GREEN), (6.0, BLUE), (18.0, YELLOW)] {
    scene.add(Sphere::new(Vec3::new(x, 3.0, 22.0), 6.0, matte(k_d)));
  }

  scene.add_light(Light { pos: Vec3::new(-5.0, 10.0, 7.0), i: STRONG_I });
  scene.add_light(Light { pos: Vec3::new(10.0, 7.0, 5.0), i: LOW_I });

  let camera = Camera::new(Vec3::new(0.0, 6.5, 10.5), Vec3::new(0.0, -0.5, -2.0), Vec3::Y, 45.0, aspect());
  Job { scene, camera, width: WIDTH, height: HEIGHT, n: 8 }
}

// ---------------- image 9: depth of field ----------------
// seven balls in a line going away from the camera. the lens focuses on the middle (green) one, and the
// others blur more the further they are from that plane of focus
pub fn depth_of_field() -> Job {
  let mut scene = Scene::new();
  scene.add(Plane::new(Vec3::new(0.0, -1.0, 0.0), Vec3::Y, matte(GROUND)));
  let balls = [
    (Vec3::new(-3.0, 0.0, 4.0), RED),
    (Vec3::new(-2.0, 0.0, 0.0), YELLOW),
    (Vec3::new(-1.0, 0.0, -4.0), Vec3::new(0.95, 0.45, 0.15)), // orange
    (Vec3::new(0.0, 0.0, -8.0), GREEN),                         // in focus
    (Vec3::new(1.0, 0.0, -12.0), Vec3::new(0.15, 0.65, 0.75)),  // teal
    (Vec3::new(2.0, 0.0, -16.0), BLUE),
    (Vec3::new(3.0, 0.0, -20.0), Vec3::new(0.55, 0.25, 0.85)),  // violet
  ];
  for (c, k_d) in balls {
    scene.add(Sphere::new(c, 1.0, Material { k_d, k_s: SPECULAR, p: 100.0 }));
  }

  scene.add_area_light(square_light(Vec3::new(-6.0, 10.0, 4.0), 4.0, STRONG_I));
  scene.add_light(Light { pos: Vec3::new(10.0, 7.0, 5.0), i: LOW_I });

  let eye = Vec3::new(0.0, 2.0, 10.0);
  let target = Vec3::new(0.0, 0.0, -8.0); // the green ball
  let mut camera = Camera::new(eye, target, Vec3::Y, 45.0, aspect());
  camera.set_lens(0.5, (target - eye).length());
  Job { scene, camera, width: WIDTH, height: HEIGHT, n: 6 }
}

// ---------------- image 10: all of it together ----------------
// stage 4's earth in focus on a glossy floor, a perfect mirror ball and a blurry gold one on either side,
// colored balls in front and behind out of focus, everything under one big area light
pub fn everything() -> Job {
  let mut scene = Scene::new();
  let mut floor = Plane::new(Vec3::new(0.0, -1.0, 0.0), Vec3::Y, matte(Vec3::splat(0.35)));
  floor.set_mirror(Mirror { k_m: Vec3::splat(0.35), a: 0.15 });
  scene.add(floor);

  let mut earth = Sphere::new(Vec3::new(0.0, 0.5, 0.0), 1.5, Material { k_d: Vec3::ONE, k_s: Vec3::splat(0.15), p: 50.0 });
  earth.set_texture(Texture::load("textures/earth-map.jpg"));
  earth.transform_mut().set_rotation(Vec3::new(0.0, 90f32.to_radians(), -23.5f32.to_radians()));
  scene.add(earth);

  let mut mirror = Sphere::new(Vec3::new(-3.5, 0.0, -1.5), 1.0, matte(Vec3::splat(0.05)));
  mirror.set_mirror(Mirror { k_m: Vec3::splat(0.95), a: 0.0 });
  scene.add(mirror);

  let mut gold = Sphere::new(Vec3::new(3.5, 0.0, -1.5), 1.0, Material { k_d: Vec3::new(0.25, 0.15, 0.05), k_s: Vec3::splat(0.5), p: 100.0 });
  gold.set_mirror(Mirror { k_m: Vec3::new(0.85, 0.65, 0.25), a: 0.25 });
  scene.add(gold);

  // out of focus: two small balls in front, two big ones behind
  let others = [
    (Vec3::new(-1.5, -0.5, 4.0), 0.5, RED),
    (Vec3::new(2.0, -0.5, 3.5), 0.5, YELLOW),
    (Vec3::new(-6.0, 0.5, -9.0), 1.5, BLUE),
    (Vec3::new(5.5, 0.5, -10.0), 1.5, GREEN),
  ];
  for (c, r, k_d) in others {
    scene.add(Sphere::new(c, r, Material { k_d, k_s: SPECULAR, p: 100.0 }));
  }

  scene.add_area_light(square_light(Vec3::new(-4.0, 9.0, 6.0), 5.0, Vec3::splat(0.85)));
  scene.add_light(Light { pos: Vec3::new(8.0, 5.0, 8.0), i: Vec3::splat(0.25) });

  let eye = Vec3::new(0.0, 2.5, 9.0);
  let target = Vec3::new(0.0, 0.5, 0.0); // the earth
  let mut camera = Camera::new(eye, target, Vec3::Y, 45.0, aspect());
  camera.set_lens(0.25, (target - eye).length());
  Job { scene, camera, width: WIDTH, height: HEIGHT, n: 6 }
}

// ---------------- image 11: the stage 3 blender scene, final version ----------------
// the key light is an area light now, so the vase's shadow goes soft, the table top is glossy, and the
// camera focuses on the vase. about 6900 triangles with no BVH (the proposal leaves it out), so this one
// is for the render farm: cargo run --release -- render 11 --servers ...
pub fn table() -> Job {
  let mut scene = Scene::new();
  scene.add(load_obj("models/vase.obj", Material { k_d: Vec3::new(0.05, 0.5, 0.55), k_s: Vec3::splat(0.65), p: 80.0 }));
  let mut table = load_obj("models/table.obj", Material { k_d: Vec3::new(0.65, 0.35, 0.15), k_s: Vec3::splat(0.25), p: 25.0 });
  table.set_mirror(Mirror { k_m: Vec3::splat(0.25), a: 0.25 });
  scene.add(table);
  scene.add(load_obj("models/backdrop.obj", Material { k_d: Vec3::new(0.55, 0.55, 0.5), k_s: Vec3::ZERO, p: 1.0 }));

  // stage 3's warm key light, now 1.5 wide. the cool fill and the violet light stay points
  scene.add_area_light(square_light(Vec3::new(3.25, 4.5, -1.25), 1.5, Vec3::new(0.95, 0.75, 0.55)));
  scene.add_light(Light { pos: Vec3::new(0.0, 9.0, 3.0), i: Vec3::new(0.35, 0.35, 0.5) });
  scene.add_light(Light { pos: Vec3::new(-6.5, 1.5, 4.5), i: Vec3::new(0.45, 0.15, 0.5) });

  let (width, height) = (1280, 720);
  let eye = Vec3::new(1.5, 4.5, 3.5);
  let target = Vec3::new(-3.0, 3.0, -0.25); // the vase
  let mut camera = Camera::new(eye, target, Vec3::Y, 30.0, width as f32 / height as f32);
  camera.set_lens(0.15, (target - eye).length());
  Job { scene, camera, width, height, n: 4 }
}

// ---------------- image 12: showcase, every effect at once and a lot of it ----------------
// a chrome ball in focus between a copper and a gold one (three levels of gloss) on a polished floor, a
// stacked pyramid and a cluster of small balls in front, a field of balls behind, all blurred by the lens.
// four colored area lights (warm key, cool fill, white top, magenta from behind) overlap into soft colored
// shadows. 1280 x 720 at 16 x 16 samples a pixel (the most a server takes), slow on purpose, for the
// render farm: cargo run --release -- view 12 --hub 10.20.0.1:8000
pub fn showcase() -> Job {
  const ORANGE: Vec3 = Vec3::new(0.95, 0.45, 0.15);
  const TEAL: Vec3 = Vec3::new(0.15, 0.65, 0.75);
  const VIOLET: Vec3 = Vec3::new(0.55, 0.25, 0.85);

  let mut scene = Scene::new();
  scene.set_background(Vec3::new(0.05, 0.05, 0.15));
  let mut floor = Plane::new(Vec3::new(0.0, -1.0, 0.0), Vec3::Y, matte(Vec3::splat(0.25)));
  floor.set_mirror(Mirror { k_m: Vec3::splat(0.35), a: 0.05 });
  scene.add(floor);

  // in focus: chrome (sharp), copper (a bit blurry), gold (blurrier)
  scene.add(mirror_ball(Vec3::new(0.0, 0.5, 0.0), 1.5, Vec3::splat(0.05), Vec3::splat(0.95), 0.0));
  scene.add(mirror_ball(Vec3::new(3.5, 0.0, -0.5), 1.0, Vec3::new(0.35, 0.15, 0.05), Vec3::new(0.95, 0.55, 0.45), 0.15));
  scene.add(mirror_ball(Vec3::new(-3.5, 0.0, -0.5), 1.0, Vec3::new(0.25, 0.15, 0.05), Vec3::new(0.85, 0.65, 0.25), 0.35));

  // front left: three balls on the floor and one resting on top of them
  let pyramid = [
    (Vec3::new(-4.75, -0.5, 2.0), RED),
    (Vec3::new(-3.75, -0.5, 2.0), GREEN),
    (Vec3::new(-4.25, -0.5, 2.85), BLUE),
    (Vec3::new(-4.25, 0.35, 2.25), YELLOW),
  ];
  for (c, k_d) in pyramid {
    scene.add(Sphere::new(c, 0.5, shiny(k_d)));
  }

  // front right: a violet and an orange ball next to a glossy teal one
  scene.add(Sphere::new(Vec3::new(4.0, -0.5, 2.5), 0.5, shiny(VIOLET)));
  scene.add(Sphere::new(Vec3::new(3.25, -0.65, 3.5), 0.35, shiny(ORANGE)));
  scene.add(mirror_ball(Vec3::new(5.0, -0.25, 1.5), 0.75, Vec3::new(0.05, 0.35, 0.35), Vec3::new(0.15, 0.55, 0.65), 0.25));

  // close to the camera, so far out of focus
  scene.add(Sphere::new(Vec3::new(-1.75, -0.65, 4.5), 0.35, shiny(YELLOW)));
  scene.add(mirror_ball(Vec3::new(1.5, -0.5, 4.0), 0.5, Vec3::splat(0.05), Vec3::splat(0.85), 0.0));

  // behind, also out of focus: small balls on both sides, big ones further back
  let behind = [
    (Vec3::new(-7.0, -0.5, -3.0), 0.5, TEAL),
    (Vec3::new(-4.0, -0.5, -7.0), 0.5, YELLOW),
    (Vec3::new(2.25, -0.25, -4.0), 0.75, VIOLET),
    (Vec3::new(3.5, -0.5, -6.5), 0.5, RED),
    (Vec3::new(6.5, -0.5, -3.0), 0.5, BLUE),
    (Vec3::new(7.5, -0.65, -1.5), 0.35, YELLOW),
    (Vec3::new(-6.5, 1.0, -8.0), 2.0, BLUE),
    (Vec3::new(10.0, 0.5, -7.0), 1.5, ORANGE),
    (Vec3::new(-11.0, 0.5, -14.0), 1.5, YELLOW),
    (Vec3::new(11.0, 1.0, -16.0), 2.0, VIOLET),
    (Vec3::new(1.0, 3.0, -28.0), 4.0, RED),
  ];
  for (c, r, k_d) in behind {
    scene.add(Sphere::new(c, r, shiny(k_d)));
  }
  scene.add(mirror_ball(Vec3::new(-5.5, -0.65, -4.5), 0.35, Vec3::splat(0.05), Vec3::splat(0.85), 0.0));
  scene.add(mirror_ball(Vec3::new(-8.5, -0.25, -5.5), 0.75, RED, Vec3::splat(0.35), 0.15));
  scene.add(mirror_ball(Vec3::new(8.5, -0.25, -4.0), 0.75, Vec3::splat(0.05), Vec3::splat(0.85), 0.0));
  scene.add(mirror_ball(Vec3::new(-3.0, 1.0, -14.0), 2.0, Vec3::splat(0.05), Vec3::splat(0.85), 0.0));
  scene.add(mirror_ball(Vec3::new(5.0, 1.5, -10.0), 2.5, GREEN, Vec3::splat(0.35), 0.25));

  // image 8's big colored balls behind the camera (out of its view), for the mirrors to show
  for (x, k_d) in [(-18.0, RED), (-6.0, GREEN), (6.0, BLUE), (18.0, YELLOW)] {
    scene.add(Sphere::new(Vec3::new(x, 3.0, 25.0), 6.0, matte(k_d)));
  }

  scene.add_area_light(square_light(Vec3::new(-6.0, 9.0, 6.0), 4.0, Vec3::new(0.75, 0.55, 0.35))); // warm key
  scene.add_area_light(square_light(Vec3::new(8.0, 6.0, 5.0), 3.0, Vec3::new(0.25, 0.35, 0.65)));  // cool fill
  scene.add_area_light(square_light(Vec3::new(0.0, 11.0, -3.0), 6.0, Vec3::splat(0.25)));          // white top
  scene.add_area_light(square_light(Vec3::new(4.0, 7.0, -18.0), 4.0, Vec3::new(0.45, 0.15, 0.35))); // magenta, from behind

  let (width, height) = (1280, 720);
  let eye = Vec3::new(0.0, 2.5, 11.0);
  let target = Vec3::new(0.0, 0.5, 0.0); // the chrome ball
  let mut camera = Camera::new(eye, target, Vec3::Y, 40.0, width as f32 / height as f32);
  camera.set_lens(0.5, (target - eye).length());
  Job { scene, camera, width, height, n: 16 }
}

// ---------------- option d demo: each effect off and on (cargo run --release -- demo) ----------------
// one scene with all four effects in it, each with its own switch: soft shadows (a 6 x 3 area light, or the
// same light shrunk to its middle), depth of field (a 0.5 wide lens, or the pinhole), glossy reflection (the
// mirror ball's blur a = 0.35, or a sharp mirror) and anti-aliasing (n x n samples per pixel). n = 1 turns
// all of them off, that's stage 4's renderer (trace.rs pixel_color)
pub fn demo(n: u32, soft: bool, lens: bool, gloss: bool) -> Job {
  let mut scene = Scene::new();
  scene.add(Plane::new(Vec3::new(0.0, -1.0, 0.0), Vec3::Y, matte(GROUND)));

  // in focus: the mirror ball, and a red one next to it for the mirror to show
  let mut mirror = Sphere::new(Vec3::new(-1.5, 0.0, 0.0), 1.0, Material { k_d: Vec3::splat(0.05), k_s: SPECULAR, p: 100.0 });
  mirror.set_mirror(Mirror { k_m: Vec3::splat(0.85), a: if gloss { 0.35 } else { 0.0 } });
  scene.add(mirror);
  scene.add(Sphere::new(Vec3::new(1.5, 0.0, 0.0), 1.0, Material { k_d: RED, k_s: SPECULAR, p: 100.0 }));

  // out of focus: a small one in front, two behind
  let others = [
    (Vec3::new(-1.5, -0.5, 5.0), 0.5, YELLOW),
    (Vec3::new(3.0, 0.0, -6.0), 1.0, BLUE),
    (Vec3::new(-4.0, 0.0, -12.0), 1.0, GREEN),
  ];
  for (c, r, k_d) in others {
    scene.add(Sphere::new(c, r, Material { k_d, k_s: SPECULAR, p: 100.0 }));
  }
  // image 8's big colored balls behind the camera (out of its view), so the mirror has something to show
  for (x, k_d) in [(-18.0, RED), (-6.0, GREEN), (6.0, BLUE), (18.0, YELLOW)] {
    scene.add(Sphere::new(Vec3::new(x, 3.0, 22.0), 6.0, matte(k_d)));
  }

  // one light up front on the left, 6 wide and 3 deep, its middle at (-5, 7, 5). shrunk to that middle
  // it's a point light, which is also what n = 1 sees of the area light: hard shadows
  let middle = Vec3::new(-5.0, 7.0, 5.0);
  let i = Vec3::splat(0.85);
  if soft {
    scene.add_area_light(AreaLight { c: middle - Vec3::new(3.0, 0.0, 1.5), a: Vec3::new(6.0, 0.0, 0.0), b: Vec3::new(0.0, 0.0, 3.0), i });
  } else {
    scene.add_light(Light { pos: middle, i });
  }

  let eye = Vec3::new(0.0, 2.5, 10.0);
  let target = Vec3::ZERO; // halfway between the mirror ball and the red one, so the plane of focus goes through both
  let mut camera = Camera::new(eye, target, Vec3::Y, 45.0, aspect());
  if lens {
    camera.set_lens(0.5, (target - eye).length());
  }
  Job { scene, camera, width: WIDTH, height: HEIGHT, n }
}

// the demo's six renders and their files: everything off, anti-aliasing alone, then each other effect on top
// of it (they need n > 1, and any n > 1 anti-aliases), then everything on
pub fn demo_set() -> [(Job, &'static str); 6] {
  [
    (demo(1, false, false, false), "demo1-all-off.png"),
    (demo(6, false, false, false), "demo2-anti-aliasing.png"),
    (demo(6, true, false, false), "demo3-soft-shadows.png"),
    (demo(6, false, true, false), "demo4-depth-of-field.png"),
    (demo(6, false, false, true), "demo5-glossy.png"),
    (demo(6, true, true, true), "demo6-all-on.png"),
  ]
}

// the noise-versus-samples strip: the area light alone, close up on the red ball's soft shadow, once for
// each n. cli.rs puts the panels side by side, left to right
pub const STRIP_N: [u32; 5] = [1, 2, 4, 8, 16];

pub fn strip_panel(n: u32) -> Job {
  let mut job = demo(n, true, false, false);
  let (width, height) = (400, 300);
  job.camera = Camera::new(Vec3::new(3.5, 5.5, 2.5), Vec3::new(2.25, -1.0, -0.5), Vec3::Y, 45.0, width as f32 / height as f32);
  job.width = width;
  job.height = height;
  job
}

// ---------------- benchmark: the probe's sample task ----------------
// small, but with every effect in it (soft shadow, glossy floor, mirror, lens), so its time says how fast
// a server is at real work. no files, so any server can build it on its own
pub fn benchmark() -> Job {
  let mut scene = Scene::new();
  let mut floor = Plane::new(Vec3::new(0.0, -1.0, 0.0), Vec3::Y, matte(GROUND));
  floor.set_mirror(Mirror { k_m: Vec3::splat(0.25), a: 0.25 });
  scene.add(floor);
  let mut mirror = Sphere::new(Vec3::new(-1.5, 0.0, 0.0), 1.0, matte(Vec3::splat(0.05)));
  mirror.set_mirror(Mirror { k_m: Vec3::splat(0.85), a: 0.0 });
  scene.add(mirror);
  scene.add(Sphere::new(Vec3::new(1.5, 0.0, 0.0), 1.0, Material { k_d: RED, k_s: SPECULAR, p: 100.0 }));

  scene.add_area_light(square_light(Vec3::new(-2.0, 8.0, 4.0), 3.0, STRONG_I));
  scene.add_light(Light { pos: Vec3::new(6.0, 5.0, 5.0), i: LOW_I });

  let (width, height) = (64, 48);
  let mut camera = Camera::new(Vec3::new(0.0, 3.0, 7.0), Vec3::ZERO, Vec3::Y, 45.0, width as f32 / height as f32);
  camera.set_lens(0.25, 7.5);
  Job { scene, camera, width, height, n: 2 }
}

// the probe's sample tasks, small, medium and large (width, height, n). the small one is the benchmark and
// answers quickly; the other two are long enough that starting a server's threads hardly counts (at 2 x 2 a
// 20 thread PC reads 7-10x slower than it is). n goes up first: few pixels to send back, and the allocations
// each pixel makes don't hold the threads up
// this is required, since smaller task was inaccurate in providing reendering estimates
pub const PROBES: [(u32, u32, u32); 3] = [(64, 48, 2), (64, 48, 16), (128, 96, 16)];

// the benchmark at one of those sizes, the largest past the end
pub fn probe(size: usize) -> Job {
  let (width, height, n) = PROBES[size.min(PROBES.len() - 1)];
  Job { width, height, n, ..benchmark() }
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;
  use glam::Vec2;

  use crate::raytracer::trace::render_pixels;

  /// Builds each final scene, 7 to 12, checks the name of the file it is saved to, and sends its scene through
  /// `Scene::encode` and `Scene::decode` the way it travels to a render server, comparing the shape and
  /// area-light counts. Every final image must be supersampled, and numbers outside 7 to 12 are not scenes.
  #[test]
  fn every_final_scene_builds_and_survives_the_trip_to_a_server() {
    for number in 7..=12 {
      let (job, file) = final_scene(number).unwrap_or_else(|| panic!("scene {number}"));
      assert!(file.starts_with(&format!("image{number}-")));
      let decoded = Scene::decode(&job.scene.encode()).expect("should decode");
      assert_eq!(decoded.shapes().len(), job.scene.shapes().len());
      assert_eq!(decoded.area_lights().len(), job.scene.area_lights().len());
      assert!(job.n >= 4, "final images are supersampled");
    }
    assert!(final_scene(6).is_none() && final_scene(13).is_none());
  }

  /// The scenes with depth of field must focus on what they look at: a ray through the middle of the image
  /// should hit an object within 1.6 units of the focus distance.
  #[test]
  fn lens_scenes_focus_on_their_target() {
    for job in [depth_of_field(), everything(), table(), showcase()] {
      let (aperture, focus) = job.camera.lens();
      assert!(aperture > 0.0);
      // A ray through the image center should hit something close to the focus distance.
      let center = job.camera.ray(0.5, 0.5);
      let hit = job.scene.nearest_hit(&center, 1e-3, f32::INFINITY).expect("the camera looks at something");
      assert!((hit.t - focus).abs() < 1.6, "hit at {} but focused at {focus}", hit.t);
    }
  }

  /// The benchmark scene is every server's sample task, so it is built in code (no model files needed on the
  /// server) and stays cheap, at most 20,000 samples in all. It keeps an area light, so the speed it measures
  /// includes soft-shadow work.
  #[test]
  fn benchmark_needs_no_files_and_is_small() {
    let job = benchmark();
    assert!(job.width * job.height * job.n * job.n <= 20_000);
    assert!(!job.scene.area_lights().is_empty());
  }

  /// The probes are the benchmark scene at three sizes, each more samples than the one before: the small one is the
  /// benchmark itself, the medium one keeps its pixels, so what it sends back stays small, but has between 500,000
  /// and 1,000,000 samples, and the large one has more again, still 4:3 like the benchmark's camera. A size past the
  /// end is the large one.
  #[test]
  fn probes_are_the_benchmark_from_small_to_large() {
    let bench = benchmark();
    let samples: Vec<u32> = (0..PROBES.len()).map(|size| {
      let job = probe(size);
      assert_eq!(job.scene.encode(), bench.scene.encode());
      assert_eq!(job.width * 3, job.height * 4);
      job.width * job.height * job.n * job.n
    }).collect();
    assert_eq!((probe(0).width, probe(0).height, probe(0).n), (bench.width, bench.height, bench.n));
    assert_eq!((probe(1).width, probe(1).height), (bench.width, bench.height));
    assert!((500_000..=1_000_000).contains(&samples[1]), "{} samples", samples[1]);
    assert!(samples.windows(2).all(|pair| pair[0] < pair[1]), "{samples:?}");
    assert_eq!(probe(7).width, probe(PROBES.len() - 1).width);
  }

  /// Renders a job at 32 x 24, the demo's 4:3 shape, on one thread, and returns its RGB bytes.
  fn small(job: Job) -> Vec<u8> {
    let (width, height) = (32, 24);
    let pixels: Vec<u32> = (0..width * height).collect();
    render_pixels(&job.scene, &job.camera, width, height, job.n, &pixels, 1)
  }

  /// The demo's six renders switch on exactly the effects their file names say. The first is n = 1, stage 4's
  /// renderer; the rest use n = 6, and renders 3 to 5 each add one effect: the area light, the lens, or the
  /// mirror ball's glossy blur.
  #[test]
  fn demo_switches_turn_on_only_their_effect() {
    let expected = [
      (1, false, false, false),
      (6, false, false, false),
      (6, true, false, false),
      (6, false, true, false),
      (6, false, false, true),
      (6, true, true, true),
    ];
    for (k, ((job, file), (n, soft, lens, gloss))) in demo_set().iter().zip(expected).enumerate() {
      assert!(file.starts_with(&format!("demo{}-", k + 1)), "{file}");
      assert_eq!(job.n, n, "{file}");
      let lights = (job.scene.area_lights().len(), job.scene.lights().len());
      assert_eq!(lights, if soft { (1, 0) } else { (0, 1) }, "{file}");
      assert_eq!(job.camera.lens().0 > 0.0, lens, "{file}");
      let mirror = job.scene.shapes().iter().map(|s| s.mirror()).find(|m| m.k_m != Vec3::ZERO).expect("a mirror ball");
      assert_eq!(mirror.a > 0.0, gloss, "{file}");
    }
  }

  /// With soft shadows off, the area light becomes a point light at its middle with the same intensity, the
  /// point that n = 1 aims every shadow ray at. The light is a true rectangle: its edges are perpendicular and
  /// one is twice as long as the other.
  #[test]
  fn demo_point_light_is_the_area_light_shrunk_to_its_middle() {
    let soft = demo(6, true, false, false);
    let hard = demo(6, false, false, false);
    let (area, point) = (&soft.scene.area_lights()[0], &hard.scene.lights()[0]);
    assert_eq!(point.pos, area.point(Vec2::splat(0.5)));
    assert_eq!(point.i, area.i);
    assert_eq!(area.a.dot(area.b), 0.0);
    assert_eq!(area.a.length(), 2.0 * area.b.length());
  }

  /// When the lens is on, its plane of focus goes through both in-focus balls, the mirror ball and the red one:
  /// their depth along the view direction matches the focus distance.
  #[test]
  fn demo_lens_focuses_on_the_mirror_and_red_balls() {
    let job = demo(6, false, true, false);
    let (aperture, focus) = job.camera.lens();
    assert!(aperture > 0.0);
    for ball in [Vec3::new(-1.5, 0.0, 0.0), Vec3::new(1.5, 0.0, 0.0)] {
      let depth = (ball - job.camera.eye()).dot(job.camera.forward());
      assert!((depth - focus).abs() < 1e-3, "ball at depth {depth}, focus at {focus}");
    }
  }

  /// At n = 1 the switches make no difference: a small render with every effect switched on is the same as one
  /// with every effect off. One sample goes through the middle of the pixel, the lens and the light, and gets
  /// no glossy push.
  #[test]
  fn one_sample_turns_every_demo_effect_off() {
    assert_eq!(small(demo(1, true, true, true)), small(demo(1, false, false, false)));
  }

  /// Each effect changes the anti-aliased picture on its own: at n = 2, turning on the area light, the lens or
  /// the glossy blur each gives different pixels from anti-aliasing alone.
  #[test]
  fn each_demo_effect_changes_the_picture() {
    let base = small(demo(2, false, false, false));
    for (soft, lens, gloss) in [(true, false, false), (false, true, false), (false, false, true)] {
      assert_ne!(small(demo(2, soft, lens, gloss)), base, "soft {soft}, lens {lens}, gloss {gloss}");
    }
  }

  /// The strip's panels differ only in n: the same scene and camera, with the area light on and no lens or
  /// glossy blur, so whatever changes from one panel to the next is sampling noise.
  #[test]
  fn strip_panels_differ_only_in_n() {
    let first = strip_panel(STRIP_N[0]);
    for n in STRIP_N {
      let panel = strip_panel(n);
      assert_eq!(panel.n, n);
      assert_eq!(panel.scene.encode(), first.scene.encode());
      assert_eq!(panel.scene.area_lights().len(), 1);
      assert_eq!((panel.camera.eye(), panel.camera.forward()), (first.camera.eye(), first.camera.forward()));
      assert_eq!(panel.camera.lens().0, 0.0);
    }
  }
}
