use glam::{Vec2, Vec3};

use crate::raytracer::ray::Ray;
use crate::raytracer::sampler::to_disk;                // a lens sample -> a point on the round lens
use crate::network::wire::{Reader, WireResult, Writer}; // encode and decode below


#[derive(Clone)] // the viewer hands copies to the render farm
pub struct Camera {
  origin: Vec3, // camera's position in world coords
  u: Vec3,      // unit "right" vector
  v: Vec3,      // unit "up" vector, up in the screen
  w: Vec3,      // unit "backward" vector, 
  // note that -w is the direction camera looks
  horizontal: Vec3,
  vertical: Vec3,
  lower_left: Vec3,
  aperture: f32,   // lens diameter, 0 = pinhole (M&S 13.4.3)
  focus_dist: f32, // distance from the eye to the plane of focus
}

impl Camera {
  pub fn new(eye: Vec3, target: Vec3, up: Vec3, 
                vfov_deg: f32, aspect: f32) -> Self {
      
    let theta = vfov_deg.to_radians();
    let h = (theta * 0.5).tan();
    let viewport_h = 2.0 * h;
    let viewport_w = aspect * viewport_h;

    let w = (eye - target).normalize();
    let u = up.cross(w).normalize();
    let v = w.cross(u);

    let horizontal = u * viewport_w;
    let vertical = v * viewport_h;
    let lower_left = eye - w - horizontal * 0.5 - vertical * 0.5;

    Self {origin: eye, u, v, w, horizontal, vertical, lower_left, aperture: 0.0, focus_dist: 1.0}
  }

  pub fn ray(&self, s: f32, t: f32) -> Ray {
    // point on the viewport this pixel looks through
    let p = self.lower_left + s * self.horizontal + t * self.vertical;
    Ray::new(self.origin, p - self.origin)
    // origin direction (not normalized)
  }

  // depth of field (M&S 13.4.3). a real camera's lens and aperture (lecture 5) come back:
  // rays leave from anywhere on a lens `aperture` wide and meet again on the plane of focus, so
  // only things at focus_dist are sharp. aperture 0 is the plain pinhole camera
  pub fn set_lens(&mut self, aperture: f32, focus_dist: f32) {
    self.aperture = aperture;
    self.focus_dist = focus_dist;
  }

  // the ray through (s, t) from the point `lens` (a sample in the unit square) on the lens
  pub fn ray_lens(&self, s: f32, t: f32, lens: Vec2) -> Ray {
    if self.aperture == 0.0 {
      return self.ray(s, t); // pinhole
    }
    // the viewport is 1 unit in front of the eye, so stretching eye -> p by focus_dist lands on the plane of focus
    let p = self.lower_left + s * self.horizontal + t * self.vertical;
    let focus = self.origin + (p - self.origin) * self.focus_dist;
    let d = to_disk(lens) * (self.aperture * 0.5); // round lens, in the camera's u-v plane
    let o = self.origin + d.x * self.u + d.y * self.v;
    Ray::new(o, focus - o)
  }

  // where the eye is, for the viewer
  pub fn eye(&self) -> Vec3 {
    self.origin
  }

  pub fn forward(&self) -> Vec3 {
    -self.w
  }

  // back out of new(): viewport_h = 2 tan(vfov / 2)
  pub fn vfov(&self) -> f32 {
    2.0 * (self.vertical.length() * 0.5).atan().to_degrees()
  }

  pub fn lens(&self) -> (f32, f32) {
    (self.aperture, self.focus_dist)
  }

  // compact form (wire.rs). the finished vectors go out as they are, so the server's
  // rays are the client's rays bit for bit
  pub fn encode(&self, w: &mut Writer) {
    for v in [self.origin, self.u, self.v, self.w, self.horizontal, self.vertical, self.lower_left] {
      w.vec3(v);
    }
    w.f32(self.aperture);
    w.f32(self.focus_dist);
  }

  pub fn decode(r: &mut Reader) -> WireResult<Self> {
    Ok(Self {
      origin: r.vec3()?,
      u: r.vec3()?,
      v: r.vec3()?,
      w: r.vec3()?,
      horizontal: r.vec3()?,
      vertical: r.vec3()?,
      lower_left: r.vec3()?,
      aperture: r.f32()?,
      focus_dist: r.f32()?,
    })
  }
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;

  fn assert_vec3_eq(a: Vec3, b: Vec3) {
    const EPSILON: f32 = 1e-4;
    assert!(
      a.abs_diff_eq(b, EPSILON),
      "expected {} to equal {} (within {})",
      a, b, EPSILON
    );
  }

  // Canonical camera: at origin, looking down -z, up is +y, 90-degree
  // vertical fov, square aspect. This makes viewport_h = viewport_w = 2,
  // so corners land on easy-to-check integer coordinates.
  fn canonical_camera() -> Camera {
    Camera::new(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0), Vec3::Y, 90.0, 1.0)
  }

  #[test]
  fn ray_origin_is_always_the_eye() {
    let eye = Vec3::new(3.0, 4.0, 5.0);
    let cam = Camera::new(eye, Vec3::ZERO, Vec3::Y, 90.0, 1.0);
    for &(s, t) in &[(0.0, 0.0), (0.5, 0.5), (1.0, 1.0), (-2.0, 3.0)] {
      assert_vec3_eq(cam.ray(s, t).get_origin(), eye);
    }
  }

  #[test]
  fn center_ray_points_straight_at_target() {
    let cam = canonical_camera();
    // (s, t) = (0.5, 0.5) should pass through the center of the viewport,
    // i.e. straight down -z from the eye.
    let ray = cam.ray(0.5, 0.5);
    assert_vec3_eq(ray.get_direction(), Vec3::new(0.0, 0.0, -1.0));
  }

  #[test]
  fn corner_rays_match_expected_viewport_corners() {
    let cam = canonical_camera();
    // With eye at origin, viewport_w = viewport_h = 2, and the plane
    // 1 unit in front of the eye at z = -1, the four corners are at
    // x, y in {-1, 1}, z = -1.
    assert_vec3_eq(
      cam.ray(0.0, 0.0).get_direction(),
      Vec3::new(-1.0, -1.0, -1.0).normalize(),
    );
    assert_vec3_eq(
      cam.ray(1.0, 0.0).get_direction(),
      Vec3::new(1.0, -1.0, -1.0).normalize(),
    );
    assert_vec3_eq(
      cam.ray(0.0, 1.0).get_direction(),
      Vec3::new(-1.0, 1.0, -1.0).normalize(),
    );
    assert_vec3_eq(
      cam.ray(1.0, 1.0).get_direction(),
      Vec3::new(1.0, 1.0, -1.0).normalize(),
    );
  }

  #[test]
  fn t_zero_is_bottom_and_t_one_is_top() {
    let cam = canonical_camera();
    // Increasing t should move the ray target upward (+y), confirming
    // t=0 is the bottom row and t=1 is the top row, not flipped.
    let bottom = cam.ray(0.5, 0.0).get_direction();
    let top = cam.ray(0.5, 1.0).get_direction();
    assert!(top.y > bottom.y);
  }

  #[test]
  fn s_zero_is_left_and_s_one_is_right() {
    let cam = canonical_camera();
    let left = cam.ray(0.0, 0.5).get_direction();
    let right = cam.ray(1.0, 0.5).get_direction();
    assert!(right.x > left.x);
  }

  #[test]
  fn ray_direction_is_always_normalized() {
    let cam = canonical_camera();
    for &(s, t) in &[(0.0, 0.0), (0.3, 0.7), (1.0, 1.0), (5.0, -3.0)] {
      let dir = cam.ray(s, t).get_direction();
      assert!(
        (dir.length() - 1.0).abs() < 1e-4,
        "direction {} was not unit length",
        dir
      );
    }
  }

  #[test]
  fn wide_aspect_ratio_stretches_horizontal_spread_more_than_vertical() {
    let wide = Camera::new(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0), Vec3::Y, 90.0, 4.0);
    // Left/right edges should now be much farther apart in x than in a
    // square-aspect camera, while top/bottom in y is unaffected by aspect.
    let left = wide.ray(0.0, 0.5).get_direction();
    let right = wide.ray(1.0, 0.5).get_direction();
    assert!((right.x - left.x) > 1.0);
  }

  #[test]
  fn narrow_fov_makes_all_rays_nearly_parallel() {
    // As vfov shrinks toward 0, the viewport shrinks toward a point, so
    // corner rays should converge toward the straight-ahead direction.
    let cam = Camera::new(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0), Vec3::Y, 0.01, 1.0);
    let corner = cam.ray(0.0, 0.0).get_direction();
    let center = cam.ray(0.5, 0.5).get_direction();
    assert_vec3_eq(corner, center);
  }

  #[test]
  fn wide_fov_still_produces_finite_normalized_directions() {
    // Near a 180-degree fov, tan(theta/2) blows up and the viewport
    // becomes huge, but the resulting ray direction must still be a
    // finite, normalized vector rather than NaN or infinity.
    let cam = Camera::new(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0), Vec3::Y, 179.9, 1.0);
    let dir = cam.ray(0.0, 0.0).get_direction();
    assert!(dir.is_finite(), "direction {} was not finite", dir);
    assert!((dir.length() - 1.0).abs() < 1e-3);
  }

  #[test]
  fn eye_equal_to_target_produces_nan_direction() {
    // Degenerate case: eye == target means (eye - target) is the zero
    // vector, so normalize() divides by zero. This test documents the
    // current behavior (NaN) rather than asserting it's desirable -
    // callers must avoid passing eye == target.
    let eye = Vec3::new(1.0, 2.0, 3.0);
    let cam = Camera::new(eye, eye, Vec3::Y, 90.0, 1.0);
    let dir = cam.ray(0.5, 0.5).get_direction();
    assert!(dir.x.is_nan() || dir.y.is_nan() || dir.z.is_nan());
  }

  #[test]
  fn up_parallel_to_view_direction_produces_nan_direction() {
    // Degenerate case: if `up` is parallel (or anti-parallel) to the
    // viewing direction, up.cross(w) is the zero vector, so normalize()
    // divides by zero. This documents current behavior rather than
    // asserting it's desirable - callers must avoid this configuration.
    let cam = Camera::new(
      Vec3::ZERO,
      Vec3::new(0.0, 0.0, -1.0),
      Vec3::new(0.0, 0.0, 5.0), // parallel to (eye - target)
      90.0,
      1.0,
    );
    let dir = cam.ray(0.5, 0.5).get_direction();
    assert!(dir.x.is_nan() || dir.y.is_nan() || dir.z.is_nan());
  }

  #[test]
  fn coordinates_outside_unit_range_extrapolate_beyond_viewport() {
    // s, t are not clamped to [0, 1], so values outside that range
    // should extrapolate linearly past the viewport edges rather than
    // panicking or clamping.
    let cam = canonical_camera();
    let far_right = cam.ray(2.0, 0.5).get_direction();
    let right_edge = cam.ray(1.0, 0.5).get_direction();
    assert!(far_right.x > right_edge.x);
  }

  #[test]
  fn no_aperture_means_the_pinhole_ray_whatever_the_lens_sample() {
    let cam = Camera::new(Vec3::new(1.0, 2.0, 3.0), Vec3::ZERO, Vec3::Y, 45.0, 1.5);
    for lens in [Vec2::ZERO, Vec2::splat(0.5), Vec2::new(0.9, 0.15)] {
      let (a, b) = (cam.ray(0.25, 0.75), cam.ray_lens(0.25, 0.75, lens));
      assert_eq!((a.get_origin(), a.get_direction()), (b.get_origin(), b.get_direction()));
    }
  }

  #[test]
  fn lens_rays_start_on_the_lens_and_meet_on_the_plane_of_focus() {
    let mut cam = canonical_camera(); // eye at the origin looking down -z
    cam.set_lens(0.5, 5.0);
    let focus = Vec3::new(0.0, 0.0, -5.0); // where the center ray crosses the plane of focus

    for lens in [Vec2::ZERO, Vec2::new(1.0, 0.5), Vec2::new(0.25, 0.85), Vec2::splat(0.5)] {
      let ray = cam.ray_lens(0.5, 0.5, lens);
      let o = ray.get_origin();
      assert!(o.z.abs() < 1e-6 && o.length() <= 0.25 + 1e-5, "{o} is off the lens");
      // follow the ray to z = -5
      let t = -5.0 / ray.get_direction().z;
      assert_vec3_eq(ray.evaluate_point(t), focus);
    }
    // the center of the lens is the eye
    assert_vec3_eq(cam.ray_lens(0.5, 0.5, Vec2::splat(0.5)).get_origin(), Vec3::ZERO);
  }

  #[test]
  fn getters_give_back_what_new_was_given() {
    let mut cam = Camera::new(Vec3::new(0.0, 6.5, 10.5), Vec3::new(0.0, -0.5, -2.0), Vec3::Y, 45.0, 4.0 / 3.0);
    cam.set_lens(0.25, 12.5);
    assert_vec3_eq(cam.eye(), Vec3::new(0.0, 6.5, 10.5));
    assert_vec3_eq(cam.forward(), (Vec3::new(0.0, -0.5, -2.0) - Vec3::new(0.0, 6.5, 10.5)).normalize());
    assert!((cam.vfov() - 45.0).abs() < 1e-3);
    assert_eq!(cam.lens(), (0.25, 12.5));
  }

  #[test]
  fn decoded_camera_shoots_the_same_rays() {
    let mut cam = Camera::new(Vec3::new(3.0, 4.0, 5.0), Vec3::ZERO, Vec3::Y, 30.0, 16.0 / 9.0);
    cam.set_lens(0.35, 7.5);
    let mut w = Writer::new();
    cam.encode(&mut w);
    let back = Camera::decode(&mut Reader::new(&w.bytes)).unwrap();
    for (s, t, lens) in [(0.0, 0.0, Vec2::ZERO), (0.25, 0.75, Vec2::new(0.15, 0.95))] {
      let (a, b) = (cam.ray_lens(s, t, lens), back.ray_lens(s, t, lens));
      assert_eq!((a.get_origin(), a.get_direction()), (b.get_origin(), b.get_direction()));
    }
  }
}