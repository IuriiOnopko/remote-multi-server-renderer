use glam::{Vec2, Vec3};

use crate::network::wire::{Reader, WireResult, Writer}; // encode and decode below

// image texture from lecture 13 slide 15, every texel is a color in 0..1
pub struct Texture {
  w: usize,
  h: usize,
  texels: Vec<Vec3>, // row 0 = top of the image
}

impl Texture {
  pub fn new(w: usize, h: usize, texels: Vec<Vec3>) -> Self {
    Self { w, h, texels }
  }

  // png / jpg -> texels, 0..255 bytes -> 0..1 like the reverse of to_rgb
  pub fn load(path: &str) -> Self {
    let img = image::open(path).expect("failed to load texture").to_rgb8();
    let (w, h) = (img.width() as usize, img.height() as usize);
    let texels = img.pixels().map(|px| Vec3::new(px[0] as f32, px[1] as f32, px[2] as f32) / 255.0).collect(); 

    Self { w, h, texels }
  }

  // lecture 13 slide 15
  fn texel(&self, x: i32, y: i32) -> Vec3 { // REPEAT wrap
    let x = x.rem_euclid(self.w as i32) as usize; // rem_euclid: never negative
    let y = y.rem_euclid(self.h as i32) as usize;
    self.texels[y * self.w + x]
  }

  // lecture 13 slide 15
  pub fn sample_nearest(&self, uv: Vec2) -> Vec3 {
    self.texel((uv.x * self.w as f32).floor() as i32, (uv.y * self.h as f32).floor() as i32)
  }

  
  // lecture 13 slide 14, mix of the 4 closest texels
  // since the option is overall better, I will currently simply hard-code this in (aliasing is not an issue
  // for the current stage project)
  pub fn sample_bilinear(&self, uv: Vec2) -> Vec3 {
    let (x, y) = (uv.x * self.w as f32 - 0.5, uv.y * self.h as f32 - 0.5); // from texel centers
    let (s, t) = (x - x.floor(), y - y.floor());
    let (i, j) = (x.floor() as i32, y.floor() as i32);
    let top = self.texel(i, j).lerp(self.texel(i + 1, j), s);
    let bot = self.texel(i, j + 1).lerp(self.texel(i + 1, j + 1), s);
    top.lerp(bot, t)
  }
}

// compact form (wire.rs): w, h, then a byte per channel. load made the texels from
// 0..255 bytes, so turning them back into bytes loses nothing (4x smaller than sending f32s)
impl Texture {
  pub fn encode(&self, w: &mut Writer) {
    w.u32(self.w as u32);
    w.u32(self.h as u32);
    let mut bytes = Vec::with_capacity(self.texels.len() * 3);
    for texel in &self.texels {
      let c = (texel.clamp(Vec3::ZERO, Vec3::ONE) * 255.0).round();
      bytes.extend([c.x as u8, c.y as u8, c.z as u8]);
    }
    w.bytes(&bytes);
  }

  pub fn decode(r: &mut Reader) -> WireResult<Self> {
    let (w, h) = (r.u32()? as usize, r.u32()? as usize);
    let bytes = r.bytes()?;
    // texel() divides by w and h, so neither can be 0
    if w == 0 || h == 0 || w.checked_mul(h).and_then(|n| n.checked_mul(3)) != Some(bytes.len()) {
      return Err(format!("texture {w} x {h} doesn't match its {} bytes", bytes.len()));
    }
    // same math as load
    let texels = bytes.chunks(3).map(|px| Vec3::new(px[0] as f32, px[1] as f32, px[2] as f32) / 255.0).collect();
    Ok(Self { w, h, texels })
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

  // w x h texture where texel (x, y) = (x, y, 0), so a color tells you which texel it came from
  fn index_texture(w: usize, h: usize) -> Texture {
    let mut texels = Vec::new();
    for y in 0..h {
      for x in 0..w {
        texels.push(Vec3::new(x as f32, y as f32, 0.0));
      }
    }
    Texture::new(w, h, texels)
  }

  #[test]
  fn nearest_matches_the_lecture_example() {
    // lecture 13 slide 13: 6 x 4 texture, (0.603, 0.325) -> texel (3, 1)
    let tex = index_texture(6, 4);
    assert_vec3_eq(tex.sample_nearest(Vec2::new(0.603, 0.325)), Vec3::new(3.0, 1.0, 0.0));
  }

  #[test]
  fn v_zero_is_the_top_row() {
    let tex = index_texture(4, 4);
    assert_vec3_eq(tex.sample_nearest(Vec2::new(0.1, 0.0)), Vec3::new(0.0, 0.0, 0.0));
    assert_vec3_eq(tex.sample_nearest(Vec2::new(0.1, 0.99)), Vec3::new(0.0, 3.0, 0.0));
  }

  #[test]
  fn repeat_wraps_u_and_v_outside_0_to_1() {
    let tex = index_texture(4, 4);
    assert_vec3_eq(tex.sample_nearest(Vec2::new(1.1, 0.1)), tex.sample_nearest(Vec2::new(0.1, 0.1)));
    assert_vec3_eq(tex.sample_nearest(Vec2::new(-0.1, 0.1)), Vec3::new(3.0, 0.0, 0.0));
  }

  #[test]
  fn bilinear_at_a_texel_center_is_that_texel() {
    // center of texel (2, 1) in a 4 x 4 texture is u = 2.5 / 4, v = 1.5 / 4
    let tex = index_texture(4, 4);
    assert_vec3_eq(tex.sample_bilinear(Vec2::new(2.5 / 4.0, 1.5 / 4.0)), Vec3::new(2.0, 1.0, 0.0));
  }

  #[test]
  fn bilinear_halfway_between_two_texels_is_their_average() {
    // two texels side by side: black and white
    let tex = Texture::new(2, 1, vec![Vec3::ZERO, Vec3::ONE]);
    assert_vec3_eq(tex.sample_bilinear(Vec2::new(0.5, 0.5)), Vec3::splat(0.5));
  }

  #[test]
  fn bilinear_blends_across_the_seam() {
    // left of the first texel center it mixes in the last column (wrap), not black
    let tex = Texture::new(2, 1, vec![Vec3::ZERO, Vec3::ONE]);
    assert_vec3_eq(tex.sample_bilinear(Vec2::new(0.0, 0.5)), Vec3::splat(0.5));
  }

  #[test]
  fn texels_made_from_bytes_survive_the_trip_exactly() {
    // every byte value once, the way load makes texels
    let texels: Vec<Vec3> = (0..256).map(|b| Vec3::new(b as f32, (255 - b) as f32, 7.0) / 255.0).collect();
    let tex = Texture::new(16, 16, texels.clone());

    let mut w = Writer::new();
    tex.encode(&mut w);
    assert_eq!(w.bytes.len(), 4 + 4 + 4 + 256 * 3);
    let back = Texture::decode(&mut Reader::new(&w.bytes)).unwrap();
    assert_eq!((back.w, back.h), (16, 16));
    assert_eq!(back.texels, texels);
  }

  #[test]
  fn texture_with_a_zero_side_or_wrong_size_is_rejected() {
    for (w, h, n) in [(0, 4, 0), (2, 2, 3), (4, 0, 0)] {
      let mut out = Writer::new();
      out.u32(w);
      out.u32(h);
      out.bytes(&vec![0; n * 3]);
      assert!(Texture::decode(&mut Reader::new(&out.bytes)).is_err(), "{w} x {h}");
    }
  }
}
