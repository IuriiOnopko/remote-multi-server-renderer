use glam::Vec3;

use crate::raytracer::light::{AreaLight, Light}; // AreaLight for soft shadows
use crate::raytracer::plane::Plane;              // the rest of the imports are for decode
use crate::raytracer::polymesh::Polymesh;
use crate::raytracer::ray::Ray;
use crate::raytracer::render::BG_COLOR;
use crate::raytracer::shape::{Hit, Shape};
use crate::raytracer::sphere::Sphere;
use crate::network::wire::{Reader, WireResult, Writer};


// new struct for containing all of the shapes and lights
// dyn Shape is used to indicate that all of the struct contained, implement Shape trait
// Box is used to store pointers to the values, rather than objects themselves. This is 
// useful, since Plane and Sphere have different sizes
pub struct Scene {
  shapes: Vec<Box<dyn Shape>>,
  lights: Vec<Light>,
  background: Vec3,  // color of rays that hit nothing
  area_lights: Vec<AreaLight>, // lights with a size, for soft shadows
}

impl Scene {
  pub fn new() -> Self {
    Self { shapes: Vec::new(), lights: Vec::new(), background: BG_COLOR, area_lights: Vec::new() }
  }

  // same idea as set_texture, stays BG_COLOR unless changed
  pub fn set_background(&mut self, color: Vec3) {
    self.background = color;
  }

  pub fn background(&self) -> Vec3 {
    self.background
  }

  // Overall, just takes the shape and stores a pointer to it. 
  // The 'static indicates the shape owns its data rather than borrowing it from somewhere else
  pub fn add<S: Shape + 'static>(&mut self, shape: S) {
    self.shapes.push(Box::new(shape));
  }

  pub fn add_light(&mut self, light: Light) {
    self.lights.push(light);
  }

  // Light getter for the shader to loop over
  pub fn lights(&self) -> &[Light] {
    &self.lights
  }

  // same as add_light and lights, for the area lights
  pub fn add_area_light(&mut self, light: AreaLight) {
    self.area_lights.push(light);
  }

  pub fn area_lights(&self) -> &[AreaLight] {
    &self.area_lights
  }

  // the viewer draws the shapes, moves them, and asks which one a click hit
  pub fn shapes(&self) -> &[Box<dyn Shape>] {
    &self.shapes
  }

  pub fn shape_mut(&mut self, i: usize) -> &mut dyn Shape {
    self.shapes[i].as_mut()
  }

  // same loop as nearest_hit, but it says which shape (index into shapes()) is nearest
  pub fn nearest_shape(&self, ray: &Ray, t_min: f32) -> Option<usize> {
    let mut closest = f32::INFINITY;
    let mut nearest = None;
    for (i, shape) in self.shapes.iter().enumerate() {
      if let Some(hit) = shape.hit(ray, t_min, closest) {
        closest = hit.t;
        nearest = Some(i);
      }
    }
    nearest
  }

  // the nearest hit with t_min <= t <= t_max, or None, moved from render.rs and adapted to new Hit struct
  pub fn nearest_hit(&self, ray: &Ray, t_min: f32, t_max: f32) -> Option<Hit<'_>> {
    let mut closest = t_max; // used for depth in hit function
    let mut nearest = None;

    // looks complicated, but overall just goes over each shape, and checks if it is hit with the ray
    for shape in &self.shapes {
      // updates t_max with closest hit, so if the closer hit exists, new is ignored
      if let Some(hit) = shape.hit(ray, t_min, closest) {
        closest = hit.t;
        nearest = Some(hit);
      }
    }

    return nearest;
  }

  // hit check for shadows (refered to Lecture 9, slide 14 for the overall function strcut)
  pub fn any_hit(&self, ray: &Ray, t_min: f32, t_max: f32) -> bool {
    for shape in &self.shapes {
      if shape.hit(ray, t_min, t_max).is_some() {
        return true;
      }
    }
    
    return false;
  }

  // the whole scene in compact form, sent once to every render server (wire.rs)
  pub fn encode(&self) -> Vec<u8> {
    let mut w = Writer::new();
    w.vec3(self.background);
    w.u32(self.shapes.len() as u32);
    for shape in &self.shapes {
      shape.encode(&mut w);
    }
    w.u32(self.lights.len() as u32);
    for light in &self.lights {
      light.encode(&mut w);
    }
    w.u32(self.area_lights.len() as u32);
    for light in &self.area_lights {
      light.encode(&mut w);
    }
    w.bytes
  }

  // the server side of encode. the tag in front of each shape says which decode to call
  pub fn decode(bytes: &[u8]) -> WireResult<Scene> {
    let mut r = Reader::new(bytes);
    let mut scene = Scene::new();
    scene.background = r.vec3()?;
    for _ in 0..r.count(1)? {
      let shape: Box<dyn Shape> = match r.u8()? {
        Sphere::TAG => Box::new(Sphere::decode(&mut r)?),
        Plane::TAG => Box::new(Plane::decode(&mut r)?),
        Polymesh::TAG => Box::new(Polymesh::decode(&mut r)?),
        tag => return Err(format!("unknown shape tag {tag}")),
      };
      scene.shapes.push(shape);
    }
    for _ in 0..r.count(24)? {
      scene.lights.push(Light::decode(&mut r)?);
    }
    for _ in 0..r.count(48)? {
      scene.area_lights.push(AreaLight::decode(&mut r)?);
    }
    r.finish()?;
    Ok(scene)
  }
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use glam::Vec3;
  use super::*;
  use crate::raytracer::material::Material;
  use crate::raytracer::plane::Plane;
  use crate::raytracer::sphere::Sphere;

  fn assert_vec3_eq(a: Vec3, b: Vec3) {
    const EPSILON: f32 = 1e-4;
    assert!(
      a.abs_diff_eq(b, EPSILON),
      "expected {} to equal {} (within {})",
      a, b, EPSILON
    );
  }

  fn assert_f32_eq(a: f32, b: f32) {
    const EPSILON: f32 = 1e-4;
    assert!((a - b).abs() < EPSILON, "expected {} to equal {} (within {})", a, b, EPSILON);
  }

  // these tests only care about geometry, so any material will do
  fn material() -> Material {
    Material { k_d: Vec3::new(1.0, 1.0, 1.0), k_s: Vec3::ZERO, p: 1.0 }
  }

  fn sphere(c: Vec3, r: f32) -> Sphere {
    Sphere::new(c, r, material())
  }

  // ray from (0, 0, 10) looking straight down -z
  fn ray_down_z() -> Ray {
    Ray::new(Vec3::new(0.0, 0.0, 10.0), Vec3::new(0.0, 0.0, -1.0))
  }

  #[test]
  fn background_is_bg_color_until_set() {
    let mut scene = Scene::new();
    assert_vec3_eq(scene.background(), BG_COLOR);
    scene.set_background(Vec3::ZERO);
    assert_vec3_eq(scene.background(), Vec3::ZERO);
  }

  #[test]
  fn empty_scene_never_hits() {
    let scene = Scene::new();
    assert!(scene.nearest_hit(&ray_down_z(), 0.0, f32::INFINITY).is_none());
    assert!(!scene.any_hit(&ray_down_z(), 0.0, f32::INFINITY));
  }

  #[test]
  fn ray_that_misses_everything_returns_none() {
    let mut scene = Scene::new();
    scene.add(sphere(Vec3::new(5.0, 0.0, 0.0), 1.0));
    scene.add(sphere(Vec3::new(-5.0, 0.0, 0.0), 1.0));

    assert!(scene.nearest_hit(&ray_down_z(), 0.0, f32::INFINITY).is_none());
    assert!(!scene.any_hit(&ray_down_z(), 0.0, f32::INFINITY));
  }

  #[test]
  fn nearest_hit_picks_the_closest_shape_in_either_insertion_order() {
    // Two spheres on the same ray: the front one's surface is at z = 5
    // (t = 5), the back one's at z = 1 (t = 9). The front one has to win
    // whether it was added first or last - adding order is not depth
    // order.
    let front = || sphere(Vec3::new(0.0, 0.0, 4.0), 1.0);
    let back = || sphere(Vec3::ZERO, 1.0);

    let mut front_first = Scene::new();
    front_first.add(front());
    front_first.add(back());

    let mut back_first = Scene::new();
    back_first.add(back());
    back_first.add(front());

    for scene in [front_first, back_first] {
      let hit = scene.nearest_hit(&ray_down_z(), 0.0, f32::INFINITY).expect("should hit");
      assert_f32_eq(hit.t, 5.0);
      assert_vec3_eq(hit.p, Vec3::new(0.0, 0.0, 5.0));
    }
  }

  #[test]
  fn different_kinds_of_shape_are_depth_sorted_together() {
    // unit sphere resting on the ground plane y = -1
    let mut scene = Scene::new();
    scene.add(Plane::new(Vec3::new(0.0, -1.0, 0.0), Vec3::Y, material()));
    scene.add(sphere(Vec3::ZERO, 1.0));

    // straight down over the sphere: its top (y = 1) is in front of the ground
    let over_sphere = Ray::new(Vec3::new(0.0, 5.0, 0.0), Vec3::new(0.0, -1.0, 0.0));
    let hit = scene.nearest_hit(&over_sphere, 0.0, f32::INFINITY).expect("should hit the sphere");
    assert_f32_eq(hit.t, 4.0);
    assert_vec3_eq(hit.p, Vec3::new(0.0, 1.0, 0.0));

    // straight down beside it: nothing but the ground
    let beside_sphere = Ray::new(Vec3::new(3.0, 5.0, 0.0), Vec3::new(0.0, -1.0, 0.0));
    let hit = scene.nearest_hit(&beside_sphere, 0.0, f32::INFINITY).expect("should hit the ground");
    assert_f32_eq(hit.t, 6.0);
    assert_vec3_eq(hit.p, Vec3::new(3.0, -1.0, 0.0));
    assert_vec3_eq(hit.n, Vec3::Y);
  }

  #[test]
  fn nearest_hit_respects_t_max() {
    let mut scene = Scene::new();
    scene.add(sphere(Vec3::ZERO, 1.0)); // surface at t = 9

    assert!(scene.nearest_hit(&ray_down_z(), 0.0, 8.0).is_none());
    assert!(scene.nearest_hit(&ray_down_z(), 0.0, 9.5).is_some());
  }

  #[test]
  fn any_hit_ignores_shapes_beyond_t_max() {
    // The shadow ray case: a ray from the origin straight up toward a
    // light, with a sphere whose near surface is at t = 2. If the light
    // is only 1.5 away the sphere is behind it and can't block it; if
    // the light is 10 away, the sphere is in between.
    let mut scene = Scene::new();
    scene.add(sphere(Vec3::new(0.0, 3.0, 0.0), 1.0));
    let ray = Ray::new(Vec3::ZERO, Vec3::Y);

    assert!(!scene.any_hit(&ray, 0.0, 1.5));
    assert!(scene.any_hit(&ray, 0.0, 10.0));
  }

  #[test]
  fn t_min_keeps_a_ray_from_hitting_the_surface_it_starts_on() {
    // A ray leaving the top of a sphere, straight up. Its origin is on
    // the surface, so the intersection math finds a root at t ~= 0 -
    // sometimes a hair above zero from float error. A small positive
    // t_min rejects it; this is the fix for shadow acne.
    let mut scene = Scene::new();
    scene.add(sphere(Vec3::ZERO, 1.0));
    let ray = Ray::new(Vec3::new(0.0, 1.0, 0.0), Vec3::Y);

    assert!(!scene.any_hit(&ray, 1e-3, f32::INFINITY));
    assert!(scene.nearest_hit(&ray, 1e-3, f32::INFINITY).is_none());
  }

  #[test]
  fn any_hit_agrees_with_nearest_hit_on_a_blocked_ray() {
    let mut scene = Scene::new();
    scene.add(sphere(Vec3::new(5.0, 0.0, 0.0), 1.0)); // off to the side, missed
    scene.add(sphere(Vec3::ZERO, 1.0)); // in the way

    assert!(scene.any_hit(&ray_down_z(), 0.0, f32::INFINITY));
    assert!(scene.nearest_hit(&ray_down_z(), 0.0, f32::INFINITY).is_some());
  }

  #[test]
  fn nearest_shape_names_the_shape_nearest_hit_finds() {
    let mut scene = Scene::new();
    scene.add(sphere(Vec3::new(5.0, 0.0, 0.0), 1.0));
    scene.add(sphere(Vec3::ZERO, 1.0));               // index 1, behind index 2
    scene.add(sphere(Vec3::new(0.0, 0.0, 4.0), 1.0)); // index 2, in front
    assert_eq!(scene.nearest_shape(&ray_down_z(), 1e-3), Some(2));
    let miss = Ray::new(Vec3::new(0.0, 9.0, 10.0), Vec3::new(0.0, 0.0, -1.0));
    assert_eq!(scene.nearest_shape(&miss, 1e-3), None);
  }

  #[test]
  fn decoded_scene_has_the_same_shapes_lights_and_background() {
    let mut scene = Scene::new();
    scene.set_background(Vec3::new(0.05, 0.15, 0.25));
    scene.add(Plane::new(Vec3::new(0.0, -1.0, 0.0), Vec3::Y, material()));
    scene.add(sphere(Vec3::new(0.0, 0.0, 4.0), 1.0));
    scene.add(Polymesh::pyramid(material()));
    scene.add_light(Light { pos: Vec3::new(1.0, 9.0, 2.0), i: Vec3::splat(0.75) });
    scene.add_area_light(AreaLight { c: Vec3::new(-1.0, 8.0, -1.0), a: Vec3::X, b: Vec3::Z, i: Vec3::ONE });

    let decoded = Scene::decode(&scene.encode()).expect("should decode");
    assert_eq!(decoded.shapes().len(), 3);
    assert_eq!(decoded.lights().len(), 1);
    assert_eq!(decoded.area_lights().len(), 1);
    assert_vec3_eq(decoded.background(), Vec3::new(0.05, 0.15, 0.25));
    // same nearest hits, down to the bit
    for x in [-3.0, 0.0, 0.25, 2.0] {
      let ray = Ray::new(Vec3::new(x, 5.0, 10.0), Vec3::new(0.0, -0.5, -1.0));
      let (a, b) = (scene.nearest_hit(&ray, 1e-3, f32::INFINITY), decoded.nearest_hit(&ray, 1e-3, f32::INFINITY));
      assert_eq!(a.map(|h| (h.t, h.n)), b.map(|h| (h.t, h.n)));
    }
  }

  #[test]
  fn broken_scene_bytes_are_an_error() {
    let mut scene = Scene::new();
    scene.add(sphere(Vec3::ZERO, 1.0));
    let bytes = scene.encode();
    assert!(Scene::decode(&bytes[..bytes.len() - 1]).is_err()); // cut off
    let mut wrong_tag = bytes.clone();
    wrong_tag[16] = 99; // the first shape's tag, after the background and the count
    assert!(Scene::decode(&wrong_tag).is_err());
    let mut extra = bytes;
    extra.push(0);
    assert!(Scene::decode(&extra).is_err());
  }
}
