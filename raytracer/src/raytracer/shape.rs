use glam::{Mat3, Mat4, Vec3};

use crate::raytracer::material::{Material, Mirror}; // Mirror goes into every Hit
use crate::raytracer::ray::Ray;
use crate::network::wire::{Reader, WireResult, Writer}; // encode and decode below

// translate / rotation / scale of a shape. every shape describes its
// geometry in its own local space (a sphere centered on the origin, a
// plane through the origin) and its Transform places that in the world
pub struct Transform {
  translate: Vec3,
  rotation: Vec3, // angles about the x, y and z axes, in radians
  scale: Vec3,
  world_to_local: Mat4, // inverse of the translate * rotation * scale matrix
  normal_matrix: Mat3,  // takes local normals back out to world space
}

impl Transform {
  // no translate, no rotation, scale of 1: local space is world space
  pub fn identity() -> Self {
    Self {
      translate: Vec3::ZERO,
      rotation: Vec3::ZERO,
      scale: Vec3::ONE,
      world_to_local: Mat4::IDENTITY,
      normal_matrix: Mat3::IDENTITY,
    }
  }

  pub fn set_translate(&mut self, translate: Vec3) {
    self.translate = translate;
    self.update_matrices();
  }

  // one angle per axis: (about x, about y, about z), in radians
  pub fn set_rotation(&mut self, rotation: Vec3) {
    self.rotation = rotation;
    self.update_matrices();
  }

  // every component has to be non-zero or the matrix can't be inverted
  pub fn set_scale(&mut self, scale: Vec3) {
    self.scale = scale;
    self.update_matrices();
  }

  // cached here so hit testing doesn't invert a matrix for every ray
  fn update_matrices(&mut self) {
    // local -> world. right-to-left: scale acts first, then the rotations
    // about x, y and z, then the translate
    let local_to_world = Mat4::from_translation(self.translate)
      * Mat4::from_rotation_z(self.rotation.z)
      * Mat4::from_rotation_y(self.rotation.y)
      * Mat4::from_rotation_x(self.rotation.x)
      * Mat4::from_scale(self.scale);
    self.world_to_local = local_to_world.inverse();
    // normals need the inverse transpose, otherwise a non-uniform scale
    // tilts them off the surface
    self.normal_matrix = Mat3::from_mat4(self.world_to_local).transpose();
  }

  // the same ray as seen from the shape's local space. the direction is not
  // re-normalized afterwards, so t means the same thing in both spaces
  pub fn ray_to_local(&self, ray: &Ray) -> Ray {
    let mut local = Ray::new(ray.get_origin(), ray.get_direction());
    local.transform_ray(self.world_to_local);
    local
  }

  // local-space normal -> unit world-space normal
  pub fn normal_to_world(&self, n: Vec3) -> Vec3 {
    (self.normal_matrix * n).normalize()
  }

  // for the viewer, which moves shapes and draws them
  pub fn translate(&self) -> Vec3 {
    self.translate
  }

  pub fn local_to_world(&self) -> Mat4 {
    self.world_to_local.inverse()
  }

  // compact form (wire.rs). only the three settings go out, the matrices are rebuilt from them
  pub fn encode(&self, w: &mut Writer) {
    w.vec3(self.translate);
    w.vec3(self.rotation);
    w.vec3(self.scale);
  }

  pub fn decode(r: &mut Reader) -> WireResult<Self> {
    let mut transform = Transform::identity();
    transform.translate = r.vec3()?;
    transform.rotation = r.vec3()?;
    transform.scale = r.vec3()?;
    transform.update_matrices();
    Ok(transform)
  }
}

// what a shape reports from hit_local, still in its own local space
pub struct LocalHit {
  pub t: f32,
  pub n: Vec3, // outward normal, doesn't have to be unit length
}

// the hit record: everything the shader needs to know about the nearest hit.
// the 'a means the material is borrowed from the shape that was hit, so a
// Hit can't outlive the scene it came from
pub struct Hit<'a> {
  pub t: f32,                 // how far along the ray (rays are unit length, so a distance)
  pub p: Vec3,                // the hit point
  pub n: Vec3,                // unit surface normal at p, on the side the ray came from
  pub material: &'a Material, // material of the shape that was hit
  pub k_d: Vec3,              // diffuse color at p, the texel for a textured shape
  pub mirror: Mirror,         // mirror coefficient and glossy blur of the shape that was hit
}

// INVLD anything a ray can hit. a new kind of shape stores a Transform and a
// Material and writes hit_local - hit() then works for it as-is
// Send + Sync so the render threads can share one scene
pub trait Shape: Send + Sync {
  fn transform(&self) -> &Transform;
  fn transform_mut(&mut self) -> &mut Transform;
  fn material(&self) -> &Material;

  // the per-shape intersection math. same question as the stage 1 hit
  // (ray origin e, direction d, valid range of t), but e and d have already
  // been brought into the shape's local space
  fn hit_local(&self, e: Vec3, d: Vec3, t_min: f32, t_max: f32) -> Option<LocalHit>;

  // kd(p) from lecture 13 slide 4, p is the local hit point. plain k_d unless a shape overrides it
  fn k_d(&self, _p: Vec3) -> Vec3 {
    self.material().k_d
  }

  // not a mirror unless a shape overrides it (set_mirror)
  fn mirror(&self) -> Mirror {
    Mirror::NONE
  }

  // the shape in compact form for the render servers, starting with its tag (Scene::decode)
  fn encode(&self, w: &mut Writer);

  // rough triangles in local space for the viewer's quick preview
  fn preview(&self) -> Vec<[Vec3; 3]>;

  // world-space hit test, this is what the ray tracer calls
  fn hit(&self, ray: &Ray, t_min: f32, t_max: f32) -> Option<Hit<'_>> {
    let transform = self.transform();
    let local_ray = transform.ray_to_local(ray);
    // the ? returns None right here if the shape was missed
    let local = self.hit_local(local_ray.get_origin(), local_ray.get_direction(), t_min, t_max)?;

    let mut n = transform.normal_to_world(local.n);
    // a normal facing away from the ray (inside of a sphere, back of a
    // plane) gets flipped so that n . d < 0
    if n.dot(ray.get_direction()) > 0.0 {
      n = -n;
    }

    Some(Hit {
      t: local.t,
      p: ray.evaluate_point(local.t),
      n,
      material: self.material(),
      k_d: self.k_d(local_ray.evaluate_point(local.t)), // local point, so the texture moves with the shape
      mirror: self.mirror(), // Mirror::NONE unless the shape has one
    })
  }
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use std::f32::consts::FRAC_PI_2;
  use super::*;

  fn assert_vec3_eq(a: Vec3, b: Vec3) {
    const EPSILON: f32 = 1e-4;
    assert!(
      a.abs_diff_eq(b, EPSILON),
      "expected {} to equal {} (within {})",
      a, b, EPSILON
    );
  }

  #[test]
  fn identity_leaves_rays_and_normals_alone() {
    let transform = Transform::identity();
    let local = transform.ray_to_local(&Ray::new(Vec3::new(1.0, 2.0, 3.0), Vec3::X));

    assert_vec3_eq(local.get_origin(), Vec3::new(1.0, 2.0, 3.0));
    assert_vec3_eq(local.get_direction(), Vec3::X);
    assert_vec3_eq(transform.normal_to_world(Vec3::Y), Vec3::Y);
  }

  #[test]
  fn translate_moves_the_ray_origin_the_opposite_way() {
    // a shape moved +5 in x sees the world shifted -5 in x. directions
    // and normals have no position, so translation can't touch them.
    let mut transform = Transform::identity();
    transform.set_translate(Vec3::new(5.0, 0.0, 0.0));
    let local = transform.ray_to_local(&Ray::new(Vec3::ZERO, Vec3::Z));

    assert_vec3_eq(local.get_origin(), Vec3::new(-5.0, 0.0, 0.0));
    assert_vec3_eq(local.get_direction(), Vec3::Z);
    assert_vec3_eq(transform.normal_to_world(Vec3::Y), Vec3::Y);
  }

  #[test]
  fn scale_leaves_the_local_direction_un_normalized() {
    // a shape scaled x2 sees the ray shrunk by half. the direction has to
    // stay at length 0.5 (not get re-normalized) - that is what makes a
    // local t land on the same point as the world t.
    let mut transform = Transform::identity();
    transform.set_scale(Vec3::splat(2.0));
    let world = Ray::new(Vec3::new(0.0, 0.0, 10.0), Vec3::new(0.0, 0.0, -1.0));
    let local = transform.ray_to_local(&world);

    assert_vec3_eq(local.get_origin(), Vec3::new(0.0, 0.0, 5.0));
    assert_vec3_eq(local.get_direction(), Vec3::new(0.0, 0.0, -0.5));
    // t = 4 is world (0, 0, 6), which is local (0, 0, 3)
    assert_vec3_eq(local.evaluate_point(4.0), world.evaluate_point(4.0) / 2.0);
  }

  #[test]
  fn rotation_turns_normals_with_the_shape() {
    let mut transform = Transform::identity();
    transform.set_rotation(Vec3::new(0.0, 0.0, FRAC_PI_2));
    // a quarter turn about z carries +x onto +y
    assert_vec3_eq(transform.normal_to_world(Vec3::X), Vec3::Y);
  }

  #[test]
  fn each_rotation_angle_turns_about_its_own_axis() {
    // a quarter turn about x carries +y onto +z, about y carries +z onto
    // +x, and about z carries +x onto +y
    let quarter_turns = [
      (Vec3::new(FRAC_PI_2, 0.0, 0.0), Vec3::Y, Vec3::Z),
      (Vec3::new(0.0, FRAC_PI_2, 0.0), Vec3::Z, Vec3::X),
      (Vec3::new(0.0, 0.0, FRAC_PI_2), Vec3::X, Vec3::Y),
    ];

    for (rotation, from, to) in quarter_turns {
      let mut transform = Transform::identity();
      transform.set_rotation(rotation);
      assert_vec3_eq(transform.normal_to_world(from), to);
    }
  }

  #[test]
  fn rotation_angles_apply_about_x_first_then_y_then_z() {
    // Rotations don't commute, so the order has to be pinned down. With a
    // quarter turn about both x and z: x first takes +y to +z, and the
    // turn about z then leaves +z where it is. Done the other way round
    // (z first) +y would have ended up on -x instead.
    let mut transform = Transform::identity();
    transform.set_rotation(Vec3::new(FRAC_PI_2, 0.0, FRAC_PI_2));
    assert_vec3_eq(transform.normal_to_world(Vec3::Y), Vec3::Z);
  }

  #[test]
  fn non_uniform_scale_keeps_normals_perpendicular_to_the_surface() {
    // Stretching x by 2 makes a 45-degree surface shallower, so its normal
    // has to lean toward y: (1, 1, 0) becomes (0.5, 1, 0). Pushing the
    // normal through the plain matrix would give (2, 1, 0) instead, which
    // leans the wrong way.
    let mut transform = Transform::identity();
    transform.set_scale(Vec3::new(2.0, 1.0, 1.0));

    let n = transform.normal_to_world(Vec3::new(1.0, 1.0, 0.0));
    assert_vec3_eq(n, Vec3::new(0.5, 1.0, 0.0).normalize());

    // the surface direction (1, -1, 0) stretches to (2, -1, 0), and the
    // normal must still be perpendicular to it
    assert!(n.dot(Vec3::new(2.0, -1.0, 0.0)).abs() < 1e-4);
  }

  #[test]
  fn normal_to_world_always_returns_unit_length() {
    let mut transform = Transform::identity();
    transform.set_scale(Vec3::new(3.0, 0.25, 7.0));
    transform.set_rotation(Vec3::new(0.7, -0.4, 1.3));

    let n = transform.normal_to_world(Vec3::new(4.0, -2.0, 1.0));
    assert!((n.length() - 1.0).abs() < 1e-4, "normal {} was not unit length", n);
  }

  #[test]
  fn setters_combine_as_scale_then_rotate_then_translate() {
    // Local +x scaled by 2 is (2, 0, 0), a quarter turn about z makes it
    // (0, 2, 0), and the translate moves it to (10, 2, 0). So that world
    // point has to come back as local (1, 0, 0) - and it has to do so no
    // matter which order the setters were called in.
    let mut transform = Transform::identity();
    transform.set_translate(Vec3::new(10.0, 0.0, 0.0));
    transform.set_scale(Vec3::new(2.0, 1.0, 1.0));
    transform.set_rotation(Vec3::new(0.0, 0.0, FRAC_PI_2));

    let local = transform.ray_to_local(&Ray::new(Vec3::new(10.0, 2.0, 0.0), Vec3::Z));
    assert_vec3_eq(local.get_origin(), Vec3::new(1.0, 0.0, 0.0));
  }

  #[test]
  fn decoded_transform_maps_rays_exactly_like_the_original() {
    let mut transform = Transform::identity();
    transform.set_translate(Vec3::new(1.0, -2.0, 3.5));
    transform.set_rotation(Vec3::new(0.25, 1.5, -0.75));
    transform.set_scale(Vec3::new(2.0, 0.5, 1.0));

    let mut w = Writer::new();
    transform.encode(&mut w);
    assert_eq!(w.bytes.len(), 36); // three Vec3, no matrices
    let decoded = Transform::decode(&mut Reader::new(&w.bytes)).unwrap();

    // bit for bit, so a server renders the same pixels as the client would
    let ray = Ray::new(Vec3::new(4.0, 5.0, 6.0), Vec3::new(-1.0, -0.5, -2.0));
    assert_eq!(transform.ray_to_local(&ray).get_origin(), decoded.ray_to_local(&ray).get_origin());
    assert_eq!(transform.ray_to_local(&ray).get_direction(), decoded.ray_to_local(&ray).get_direction());
    assert_eq!(transform.normal_to_world(Vec3::Y), decoded.normal_to_world(Vec3::Y));
  }

  #[test]
  fn local_to_world_undoes_ray_to_local() {
    let mut transform = Transform::identity();
    transform.set_translate(Vec3::new(3.0, 0.0, -1.0));
    transform.set_rotation(Vec3::new(0.0, FRAC_PI_2, 0.0));
    let p = Vec3::new(0.5, 1.0, 2.0);
    let local = transform.ray_to_local(&Ray::new(p, Vec3::X)).get_origin();
    assert_vec3_eq(transform.local_to_world().transform_point3(local), p);
    assert_vec3_eq(transform.translate(), Vec3::new(3.0, 0.0, -1.0));
  }
}
