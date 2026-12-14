use core::fmt;
use glam::{Mat4, Vec3};

pub struct Ray {
  origin:Vec3,
  direction:Vec3
}

impl Ray {

  pub fn new(origin:Vec3, direction:Vec3) -> Self {
    Self {
      origin, 
      direction: direction.normalize()
    }
  }

  pub fn get_origin(&self) -> Vec3 {
    self.origin
  }

  pub fn get_direction(&self) -> Vec3 {
    self.direction
  }

  pub fn transform_ray(&mut self, matrix:Mat4) {
    self.origin = matrix.transform_point3(self.origin);
    self.direction = matrix.transform_vector3(self.direction);
  }

  pub fn evaluate_point(&self, t: f32) -> Vec3 {
    self.origin + self.direction * t
  }
}

impl fmt::Display for Ray {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "Ray(origin:{}, direction: {})", self.origin, self.direction)
  }
}



// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use std::f32::consts::{FRAC_PI_2};
  use super::*;

  // Function needed since PartialEq can fail after transforms used in 
  fn assert_vec3_eq(a: Vec3, b: Vec3) {
    const EPSILON: f32 = 1e-5;
    assert!(
      a.abs_diff_eq(b, EPSILON),
      "expected {} to equal {} (within {})",
      a, b, EPSILON
    );
  }

  #[test]
  fn new_normalizes_direction() {
    let direction = Vec3::new(4.1, 2.1, 4.1);
    let ray = Ray::new(Vec3::ZERO, direction);
    assert_vec3_eq(ray.get_direction(), direction.normalize());
  }


  #[test]
  fn get_origin_returns_constructed_origin() {
    let origin = Vec3::new(1.0, 2.0, 3.0);
    let ray = Ray::new(origin, Vec3::X);
    assert_vec3_eq(ray.get_origin(), origin)
  }

  #[test]
  fn ray_equality_works_after_normalize() {
    let ray1 = Ray::new(Vec3::ZERO, Vec3::new(3.0, 4.0, 0.0));
    let ray2 = Ray::new(Vec3::ZERO, Vec3::new(6.0, 8.0, 0.0));
    assert_vec3_eq(ray1.get_origin(), ray2.get_origin());
    assert_vec3_eq(ray1.get_direction(), ray2.get_direction());
  }


  #[test]
  fn evaluate_point_moves_along_direction_by_t() {
    // dir of the ray should be (0,1,0) after normalized
    let ray = Ray::new(Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 2.0, 0.0));
    
    // at t = 5, should be (0.0, 1.0, 0.0) * 5 + (1.0, 0.0, 0.0) = (1.0, 5.0, 0.0)
    assert_vec3_eq(ray.evaluate_point(5.0), Vec3::new(1.0, 5.0, 0.0));
    
    // t=0 should return the origin
    assert_vec3_eq(ray.evaluate_point(0.0), Vec3::new(1.0, 0.0, 0.0));
  }

  #[test]
  fn transform_ray_applies_translation_and_rotation() {
    let mut ray = Ray::new(Vec3::ZERO, Vec3::X);
    let translation_point = Vec3::new(5.0, 0.0, 0.0);
    let translation = Mat4::from_translation(translation_point);
    ray.transform_ray(translation);

    // translation should move the origin point, while maintaining the direction
    assert_vec3_eq(ray.get_origin(), translation_point);
    assert_vec3_eq(ray.get_direction(), Vec3::X);


    let rotation = Mat4::from_rotation_z(FRAC_PI_2);
    ray.transform_ray(rotation);

    // rotation should change direction of the ray, as well as origin
    assert_vec3_eq(ray.get_direction(), Vec3::Y);
    assert_vec3_eq(ray.get_origin(), translation_point.rotate_z(FRAC_PI_2));
  }

  #[test]
  fn display_formats_origin_and_direction() {
    let ray = Ray::new(Vec3::ZERO, Vec3::X);
    let formatted = format!("{}", ray);
    assert!(formatted.starts_with("Ray(origin:"));
    assert!(formatted.contains("direction:"));
  }
}