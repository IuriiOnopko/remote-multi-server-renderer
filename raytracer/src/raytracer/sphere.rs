use std::f32::consts::{PI, TAU};

use glam::{Vec2, Vec3};

use crate::raytracer::material::{Material, Mirror}; // Mirror for set_mirror
use crate::raytracer::shape::{LocalHit, Shape, Transform};
use crate::raytracer::texture::Texture;
use crate::network::wire::{Reader, WireResult, Writer}; // encode and decode below

// translation from variable c now moved into Transform, while radius is still maintained here
pub struct Sphere {
  transform: Transform,
  r: f32, // radius
  material: Material,
  texture: Option<Texture>, // image wrapped around the sphere; if none -> plain k_d
  mirror: Mirror,           // Mirror::NONE unless set_mirror is called
}

impl Sphere {
  pub fn new(c: Vec3, r: f32, material: Material) -> Self {
    let mut transform = Transform::identity();
    transform.set_translate(c);
    Self { transform, r, material, texture: None, mirror: Mirror::NONE }
  }

  // set after so current calls don't have to change
  pub fn set_texture(&mut self, texture: Texture) {
    self.texture = Some(texture);
  }

  // same idea as set_texture
  pub fn set_mirror(&mut self, mirror: Mirror) {
    self.mirror = mirror;
  }
}

// lecture 14 slide 35, n = unit vector from the center to the hit point
// phi goes around the sphere and theta goes from pole to pole
fn spherical_uv(n: Vec3) -> Vec2 {
  let phi = (-n.z).atan2(n.x).rem_euclid(TAU);
  let theta = n.y.clamp(-1.0, 1.0).acos(); // 0 at the north pole
  Vec2::new(phi / TAU, theta / PI)
}

// trait implementation for Sphere
impl Shape for Sphere {
  fn transform(&self) -> &Transform {
    &self.transform
  }

  fn transform_mut(&mut self) -> &mut Transform {
    &mut self.transform
  }

  fn material(&self) -> &Material {
    &self.material
  }

  // same quadratic as stage 1, however, now accounting for the translation of the sphere to the origin
  // note that ray's origin is translated by the same amount
  fn hit_local(&self, e: Vec3, d: Vec3, t_min: f32, t_max: f32) -> Option<LocalHit> {
    let a = d.dot(d); // A
    let b = 2.0 * d.dot(e); // B
    let c = e.dot(e) - self.r * self.r; // C
    let disc = b * b - 4.0 * a * c;
    if disc < 0.0 { return None; } // the ray misses
    let sq = disc.sqrt();
    let mut t = (-b - sq) / (2.0 * a); // near root first
    if t < t_min || t > t_max {
      t = (-b + sq) / (2.0 * a); // ...else the far root
      if t < t_min || t > t_max { return None; }
    }
    let p = e + t * d;
    Some(LocalHit { t, n: p / self.r })
  }

  // decides approach if texture exists. material k_d of 1 will return texture as is
  fn k_d(&self, p: Vec3) -> Vec3 {
    match &self.texture {
      // since its a sphere, division by one should return a unit vector
      Some(texture) => self.material.k_d * texture.sample_bilinear(spherical_uv(p / self.r)), 
      None => self.material.k_d,
    }
  }

  // what set_mirror set, Mirror::NONE otherwise
  fn mirror(&self) -> Mirror {
    self.mirror
  }

  // tag, transform, radius, material, mirror, then 1 + the texture or just 0
  fn encode(&self, w: &mut Writer) {
    w.u8(Sphere::TAG);
    self.transform.encode(w);
    w.f32(self.r);
    self.material.encode(w);
    self.mirror.encode(w);
    match &self.texture {
      Some(texture) => {
        w.u8(1);
        texture.encode(w);
      }
      None => w.u8(0),
    }
  }

  // uv sphere for the viewer, 12 rings from pole to pole and 24 slices around
  fn preview(&self) -> Vec<[Vec3; 3]> {
    const RINGS: u32 = 12;
    const SLICES: u32 = 24;
    let point = |ring: u32, slice: u32| {
      let theta = PI * ring as f32 / RINGS as f32;
      let phi = TAU * slice as f32 / SLICES as f32;
      self.r * Vec3::new(theta.sin() * phi.cos(), theta.cos(), -theta.sin() * phi.sin())
    };

    let mut triangles = Vec::new();
    for ring in 0..RINGS {
      for slice in 0..SLICES {
        let (a, b) = (point(ring, slice), point(ring, slice + 1));
        let (c, d) = (point(ring + 1, slice), point(ring + 1, slice + 1));
        triangles.push([a, c, d]);
        triangles.push([a, d, b]);
      }
    }
    triangles
  }
}

// the reverse of encode for Scene::decode (the tag was already read there)
impl Sphere {
  pub const TAG: u8 = 1;

  pub fn decode(r: &mut Reader) -> WireResult<Self> {
    let transform = Transform::decode(r)?;
    let radius = r.f32()?;
    let material = Material::decode(r)?;
    let mirror = Mirror::decode(r)?;
    let texture = match r.u8()? {
      0 => None,
      _ => Some(Texture::decode(r)?),
    };
    Ok(Self { transform, r: radius, material, texture, mirror })
  }
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use std::f32::consts::FRAC_PI_2;
  use super::*;
  use crate::raytracer::ray::Ray;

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

  fn unit_sphere() -> Sphere {
    Sphere::new(Vec3::ZERO, 1.0, material())
  }

  // ray from (0, 0, 5) looking straight down -z
  fn ray_down_z() -> Ray {
    Ray::new(Vec3::new(0.0, 0.0, 5.0), Vec3::new(0.0, 0.0, -1.0))
  }

  #[test]
  fn ray_through_center_hits_near_point() {
    let sphere = unit_sphere();
    let hit = sphere
      .hit(&ray_down_z(), 0.0, f32::INFINITY)
      .expect("ray aimed at the center should hit");

    assert_f32_eq(hit.t, 4.0);
    assert_vec3_eq(hit.p, Vec3::new(0.0, 0.0, 1.0));
    assert_vec3_eq(hit.n, Vec3::new(0.0, 0.0, 1.0));
  }

  #[test]
  fn ray_missing_sphere_returns_none() {
    let sphere = unit_sphere();
    let ray = Ray::new(Vec3::new(5.0, 5.0, 5.0), Vec3::new(0.0, 0.0, -1.0));
    assert!(sphere.hit(&ray, 0.0, f32::INFINITY).is_none());
  }

  #[test]
  fn ray_starting_inside_sphere_returns_exit_point_with_normal_facing_the_ray() {
    // The near root is behind the origin (negative t) since the ray
    // starts inside the sphere, so it must be rejected in favor of the
    // far root - the point where the ray exits. The outward normal there
    // is +z, the same way the ray is going, so it comes back flipped.
    let sphere = Sphere::new(Vec3::ZERO, 2.0, material());
    let ray = Ray::new(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0));
    let hit = sphere
      .hit(&ray, 0.0, f32::INFINITY)
      .expect("ray starting inside the sphere should still hit its boundary");

    assert_f32_eq(hit.t, 2.0);
    assert_vec3_eq(hit.p, Vec3::new(0.0, 0.0, 2.0));
    assert_vec3_eq(hit.n, Vec3::new(0.0, 0.0, -1.0));
  }

  #[test]
  fn tangent_ray_grazes_sphere_at_single_point() {
    // discriminant == 0 exactly: near and far roots coincide. This must
    // still count as a hit, not a miss.
    let sphere = unit_sphere();
    let ray = Ray::new(Vec3::new(0.0, 1.0, 5.0), Vec3::new(0.0, 0.0, -1.0));
    let hit = sphere
      .hit(&ray, 0.0, f32::INFINITY)
      .expect("a tangent ray (disc == 0) should still count as a hit");

    assert_f32_eq(hit.t, 5.0);
    assert_vec3_eq(hit.p, Vec3::new(0.0, 1.0, 0.0));
  }

  #[test]
  fn sphere_entirely_behind_ray_returns_none() {
    // Both roots are negative here (sphere is behind the ray origin
    // given the ray's direction), so even though the infinite line
    // through e in direction d would intersect the sphere, the ray
    // itself (t_min = 0) should not.
    let sphere = Sphere::new(Vec3::new(0.0, 0.0, 5.0), 1.0, material());
    let ray = Ray::new(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0));
    assert!(sphere.hit(&ray, 0.0, f32::INFINITY).is_none());
  }

  #[test]
  fn t_max_clips_out_a_hit_beyond_it() {
    let sphere = unit_sphere();

    // near root (t=4) and far root (t=6) both exceed t_max = 3.
    assert!(sphere.hit(&ray_down_z(), 0.0, 3.0).is_none());

    // near root (t=4) is still within t_max = 5, so it should be used.
    let hit = sphere.hit(&ray_down_z(), 0.0, 5.0).expect("near root is within range");
    assert_f32_eq(hit.t, 4.0);
  }

  #[test]
  fn t_min_skips_near_root_and_falls_back_to_far_root() {
    // near root (t=4) is below t_min = 5, so the far root (t=6) should
    // be returned instead. The ray leaves through that point, so the
    // normal is flipped back toward the ray rather than pointing out.
    let sphere = unit_sphere();
    let hit = sphere.hit(&ray_down_z(), 5.0, f32::INFINITY).expect("far root is within range");

    assert_f32_eq(hit.t, 6.0);
    assert_vec3_eq(hit.p, Vec3::new(0.0, 0.0, -1.0));
    assert_vec3_eq(hit.n, Vec3::new(0.0, 0.0, 1.0));
  }

  #[test]
  fn center_comes_from_the_transform() {
    let sphere = Sphere::new(Vec3::new(1.0, 2.0, 3.0), 2.5, material());
    let ray = Ray::new(Vec3::new(1.0, 2.0, 13.0), Vec3::new(0.0, 0.0, -1.0));
    let hit = sphere.hit(&ray, 0.0, f32::INFINITY).expect("should hit");

    assert_f32_eq(hit.t, 7.5);
    assert_vec3_eq(hit.p, Vec3::new(1.0, 2.0, 5.5));
    assert_vec3_eq(hit.n, Vec3::new(0.0, 0.0, 1.0));
  }

  #[test]
  fn off_center_hit_has_unit_normal_pointing_away_from_center() {
    let c = Vec3::new(1.0, 2.0, 3.0);
    let sphere = Sphere::new(c, 2.5, material());
    let ray = Ray::new(Vec3::new(2.0, 3.5, 13.0), Vec3::new(0.0, 0.0, -1.0));
    let hit = sphere.hit(&ray, 0.0, f32::INFINITY).expect("should hit");

    assert_f32_eq(hit.n.length(), 1.0);
    assert_vec3_eq(hit.n, (hit.p - c).normalize());
  }

  #[test]
  fn non_uniform_scale_turns_the_sphere_into_an_ellipsoid() {
    // Unit sphere stretched x2 along y: it now reaches y = 2 but still
    // only x = 1. t stays a world distance even though the ray is
    // squashed in the sphere's local space.
    let mut sphere = unit_sphere();
    sphere.transform_mut().set_scale(Vec3::new(1.0, 2.0, 1.0));

    let from_above = Ray::new(Vec3::new(0.0, 5.0, 0.0), Vec3::new(0.0, -1.0, 0.0));
    let top = sphere.hit(&from_above, 0.0, f32::INFINITY).expect("should hit the top");
    assert_f32_eq(top.t, 3.0);
    assert_vec3_eq(top.p, Vec3::new(0.0, 2.0, 0.0));
    assert_vec3_eq(top.n, Vec3::Y);

    let from_side = Ray::new(Vec3::new(5.0, 0.0, 0.0), Vec3::new(-1.0, 0.0, 0.0));
    let side = sphere.hit(&from_side, 0.0, f32::INFINITY).expect("should hit the side");
    assert_f32_eq(side.t, 4.0);
    assert_vec3_eq(side.p, Vec3::new(1.0, 0.0, 0.0));
    assert_vec3_eq(side.n, Vec3::X);
  }

  #[test]
  fn ellipsoid_normal_is_perpendicular_to_the_stretched_surface() {
    // On the ellipsoid x^2 + (y/2)^2 + z^2 = 1 the true normal is the
    // gradient (2x, y/2, 2z). At (sqrt(1/2), sqrt(2), 0) that is (2, 1, 0)
    // normalized - not the direction from the center to the point, which
    // is what a sphere would give.
    let mut sphere = unit_sphere();
    sphere.transform_mut().set_scale(Vec3::new(1.0, 2.0, 1.0));

    let p = Vec3::new(0.5f32.sqrt(), 2.0f32.sqrt(), 0.0);
    let n = Vec3::new(2.0, 1.0, 0.0).normalize();
    // come straight in along the normal from 3 units out
    let ray = Ray::new(p + 3.0 * n, -n);
    let hit = sphere.hit(&ray, 0.0, f32::INFINITY).expect("should hit");

    assert_f32_eq(hit.t, 3.0);
    assert_vec3_eq(hit.p, p);
    assert_vec3_eq(hit.n, n);
  }

  #[test]
  fn rotation_turns_the_stretched_axis() {
    // Stretch along y, then a quarter turn about z lays the long axis
    // down along x: the shape now reaches x = 2 and only y = 1.
    let mut sphere = unit_sphere();
    sphere.transform_mut().set_scale(Vec3::new(1.0, 2.0, 1.0));
    sphere.transform_mut().set_rotation(Vec3::new(0.0, 0.0, FRAC_PI_2));

    let from_side = Ray::new(Vec3::new(5.0, 0.0, 0.0), Vec3::new(-1.0, 0.0, 0.0));
    let side = sphere.hit(&from_side, 0.0, f32::INFINITY).expect("should hit the long end");
    assert_f32_eq(side.t, 3.0);
    assert_vec3_eq(side.n, Vec3::X);

    let from_above = Ray::new(Vec3::new(0.0, 5.0, 0.0), Vec3::new(0.0, -1.0, 0.0));
    let top = sphere.hit(&from_above, 0.0, f32::INFINITY).expect("should hit the short side");
    assert_f32_eq(top.t, 4.0);
    assert_vec3_eq(top.n, Vec3::Y);
  }

  #[test]
  fn spherical_uv_puts_the_poles_at_the_top_and_bottom_rows() {
    assert_f32_eq(spherical_uv(Vec3::Y).y, 0.0);
    assert_f32_eq(spherical_uv(-Vec3::Y).y, 1.0);
    assert_f32_eq(spherical_uv(Vec3::X).y, 0.5); // equator
  }

  #[test]
  fn spherical_uv_goes_around_counterclockwise_from_plus_x() {
    // seen from above (+y): +x -> -z -> -x -> +z is a quarter of u each
    assert_f32_eq(spherical_uv(Vec3::X).x, 0.0);
    assert_f32_eq(spherical_uv(-Vec3::Z).x, 0.25);
    assert_f32_eq(spherical_uv(-Vec3::X).x, 0.5);
    assert_f32_eq(spherical_uv(Vec3::Z).x, 0.75);
  }

  #[test]
  fn spherical_uv_stays_in_0_to_1() {
    for n in [Vec3::new(1.0, 2.0, 3.0), Vec3::new(-4.0, -1.0, 0.5), Vec3::new(0.3, 0.0, -0.9)] {
      let uv = spherical_uv(n.normalize());
      assert!(uv.x >= 0.0 && uv.x < 1.0 && uv.y >= 0.0 && uv.y <= 1.0, "uv {} out of range", uv);
    }
  }

  #[test]
  fn untextured_sphere_reports_its_material_k_d() {
    let sphere = Sphere::new(Vec3::ZERO, 1.0, Material { k_d: Vec3::new(0.2, 0.4, 0.6), k_s: Vec3::ZERO, p: 1.0 });
    let hit = sphere.hit(&ray_down_z(), 0.0, f32::INFINITY).expect("should hit");
    assert_vec3_eq(hit.k_d, Vec3::new(0.2, 0.4, 0.6));
  }

  #[test]
  fn textured_sphere_reports_the_texel_at_the_hit_point() {
    // left half of the image red, right half blue. the front (+z) is u = 0.75, so blue
    let red = Vec3::new(1.0, 0.0, 0.0);
    let blue = Vec3::new(0.0, 0.0, 1.0);
    let mut sphere = unit_sphere();
    sphere.set_texture(Texture::new(4, 1, vec![red, red, blue, blue]));

    let hit = sphere.hit(&ray_down_z(), 0.0, f32::INFINITY).expect("should hit");
    assert_vec3_eq(hit.k_d, blue);

    // from behind (-z, u = 0.25) it is red
    let from_back = Ray::new(Vec3::new(0.0, 0.0, -5.0), Vec3::Z);
    let back = sphere.hit(&from_back, 0.0, f32::INFINITY).expect("should hit");
    assert_vec3_eq(back.k_d, red);
  }

  #[test]
  fn texture_turns_with_the_sphere() {
    // after a half turn about y the old back (red) faces +z
    let red = Vec3::new(1.0, 0.0, 0.0);
    let blue = Vec3::new(0.0, 0.0, 1.0);
    let mut sphere = unit_sphere();
    sphere.set_texture(Texture::new(4, 1, vec![red, red, blue, blue]));
    sphere.transform_mut().set_rotation(Vec3::new(0.0, PI, 0.0));

    let hit = sphere.hit(&ray_down_z(), 0.0, f32::INFINITY).expect("should hit");
    assert_vec3_eq(hit.k_d, red);
  }

  #[test]
  fn hit_carries_the_spheres_own_material() {
    // same Material in memory, not just one that looks the same
    let sphere = unit_sphere();
    let hit = sphere.hit(&ray_down_z(), 0.0, f32::INFINITY).expect("should hit");
    assert!(std::ptr::eq(hit.material, sphere.material()));
  }

  #[test]
  fn sphere_is_no_mirror_until_set_mirror() {
    let mut sphere = unit_sphere();
    assert_eq!(sphere.hit(&ray_down_z(), 0.0, f32::INFINITY).unwrap().mirror.k_m, Vec3::ZERO);

    sphere.set_mirror(Mirror { k_m: Vec3::splat(0.75), a: 0.25 });
    let hit = sphere.hit(&ray_down_z(), 0.0, f32::INFINITY).unwrap();
    assert_eq!(hit.mirror.k_m, Vec3::splat(0.75));
    assert_eq!(hit.mirror.a, 0.25);
  }

  #[test]
  fn decoded_sphere_hits_and_colors_exactly_like_the_original() {
    let red = Vec3::new(1.0, 0.0, 0.0);
    let blue = Vec3::new(0.0, 0.0, 1.0);
    let mut sphere = Sphere::new(Vec3::new(0.5, 0.0, -1.0), 1.5, material());
    sphere.set_texture(Texture::new(4, 1, vec![red, red, blue, blue]));
    sphere.set_mirror(Mirror { k_m: Vec3::splat(0.5), a: 0.15 });
    sphere.transform_mut().set_rotation(Vec3::new(0.0, 0.75, 0.0));

    let mut w = Writer::new();
    sphere.encode(&mut w);
    let mut r = Reader::new(&w.bytes);
    assert_eq!(r.u8(), Ok(Sphere::TAG));
    let decoded = Sphere::decode(&mut r).unwrap();
    assert!(r.finish().is_ok());

    for ray in [ray_down_z(), Ray::new(Vec3::new(2.0, 1.0, 5.0), Vec3::new(-0.25, -0.15, -1.0))] {
      let (a, b) = (sphere.hit(&ray, 0.0, f32::INFINITY).unwrap(), decoded.hit(&ray, 0.0, f32::INFINITY).unwrap());
      assert_eq!((a.t, a.n, a.k_d, a.mirror.k_m, a.mirror.a), (b.t, b.n, b.k_d, b.mirror.k_m, b.mirror.a));
    }
  }

  #[test]
  fn preview_points_lie_on_the_sphere() {
    let sphere = Sphere::new(Vec3::new(9.0, 9.0, 9.0), 2.0, material());
    let triangles = sphere.preview();
    assert_eq!(triangles.len(), 12 * 24 * 2);
    for tri in triangles {
      for p in tri {
        assert_f32_eq(p.length(), 2.0); // local space: centered on the origin
      }
    }
  }
}
