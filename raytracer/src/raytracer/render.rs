use glam::Vec3;
use crate::raytracer::camera::Camera;
use crate::raytracer::film::Film;
use crate::raytracer::material::shade_pixel;
use crate::raytracer::scene::Scene;


// aribtrary background color from my VSC theme, now adapted to 0..1 format (/255)
pub const BG_COLOR: Vec3 = Vec3::new(0.145, 0.152, 0.224);

// t_min for rays (epsilon)
pub const EPS: f32 = 1e-3;

// uses camera object, the scene of shapes, width, height
pub fn render(camera: &Camera, scene: &Scene, width: u32, height: u32) -> Film {
  // final film
  let mut film = Film::new(width, height);

  for y in 0..height { // height loop
    for x in 0..width { // width loop

      // conversion to s,t system
      let s = (x as f32 + 0.5) / width as f32;
      let t = (y as f32 + 0.5) / height as f32;
      let ray = camera.ray(s, t);

      let color = match scene.nearest_hit(&ray, EPS, f32::INFINITY) {
        Some(hit) => shade_pixel(scene, &ray, &hit), // shade the nearest hit
        None => scene.background(), // no hit, background color of the scene (previously BG_COLOR)
      };

      film.set_pixel(x, y, to_rgb(color));
    }
  }

  film
}

// color with channels in [0, 1] -> the 0..255 bytes the film stores
pub fn to_rgb(color: Vec3) -> (u8, u8, u8) { // trace.rs uses it too
  let c = color.clamp(Vec3::ZERO, Vec3::ONE) * 255.0;
  (c.x.round() as u8, c.y.round() as u8, c.z.round() as u8)
}



// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn to_rgb_maps_zero_and_one_to_the_ends_of_the_byte_range() {
    assert_eq!(to_rgb(Vec3::ZERO), (0, 0, 0));
    assert_eq!(to_rgb(Vec3::ONE), (255, 255, 255));
  }

  #[test]
  fn to_rgb_keeps_channels_in_r_g_b_order() {
    assert_eq!(to_rgb(Vec3::new(1.0, 0.0, 0.0)), (255, 0, 0));
    assert_eq!(to_rgb(Vec3::new(0.0, 0.0, 1.0)), (0, 0, 255));
  }

  #[test]
  fn to_rgb_clamps_out_of_range_channels() {
    // an unclamped color must not wrap around or go negative
    assert_eq!(to_rgb(Vec3::new(1.5, -0.5, 300.0)), (255, 0, 255));
  }

  #[test]
  fn background_is_still_the_stage_1_color() {
    assert_eq!(to_rgb(BG_COLOR), (37, 39, 57));
  }
}
