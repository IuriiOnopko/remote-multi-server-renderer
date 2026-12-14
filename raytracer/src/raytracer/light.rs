use glam::{Vec2, Vec3};

use crate::network::wire::{Reader, WireResult, Writer}; // encode and decode below


pub struct Light {
  pub pos: Vec3, // position of the light
  pub i: Vec3, // lights intensity
}

// area light for soft shadows (M&S 13.4.2): a parallelogram with corner c and edges a and b
pub struct AreaLight {
  pub c: Vec3,
  pub a: Vec3,
  pub b: Vec3,
  pub i: Vec3, // intensity, same as Light
}

impl AreaLight {
  // r = c + ξ1 a + ξ2 b, a point on the light for the sample (ξ1, ξ2) in the unit square
  pub fn point(&self, s: Vec2) -> Vec3 {
    self.c + s.x * self.a + s.y * self.b
  }
}

// compact form for the render servers (wire.rs)
impl Light {
  pub fn encode(&self, w: &mut Writer) {
    w.vec3(self.pos);
    w.vec3(self.i);
  }

  pub fn decode(r: &mut Reader) -> WireResult<Self> {
    Ok(Self { pos: r.vec3()?, i: r.vec3()? })
  }
}

impl AreaLight {
  pub fn encode(&self, w: &mut Writer) {
    w.vec3(self.c);
    w.vec3(self.a);
    w.vec3(self.b);
    w.vec3(self.i);
  }

  pub fn decode(r: &mut Reader) -> WireResult<Self> {
    Ok(Self { c: r.vec3()?, a: r.vec3()?, b: r.vec3()?, i: r.vec3()? })
  }
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;

  fn square() -> AreaLight {
    AreaLight { c: Vec3::new(-1.0, 5.0, -1.0), a: Vec3::new(2.0, 0.0, 0.0), b: Vec3::new(0.0, 0.0, 2.0), i: Vec3::ONE }
  }

  #[test]
  fn samples_cover_the_parallelogram_from_corner_to_corner() {
    let light = square();
    assert_eq!(light.point(Vec2::ZERO), light.c);
    assert_eq!(light.point(Vec2::ONE), Vec3::new(1.0, 5.0, 1.0));
    assert_eq!(light.point(Vec2::splat(0.5)), Vec3::new(0.0, 5.0, 0.0)); // center
  }

  #[test]
  fn lights_read_back_the_same() {
    let mut w = Writer::new();
    Light { pos: Vec3::new(1.0, 2.0, 3.0), i: Vec3::splat(0.5) }.encode(&mut w);
    square().encode(&mut w);

    let mut r = Reader::new(&w.bytes);
    let light = Light::decode(&mut r).unwrap();
    let area = AreaLight::decode(&mut r).unwrap();
    assert_eq!((light.pos, light.i), (Vec3::new(1.0, 2.0, 3.0), Vec3::splat(0.5)));
    assert_eq!((area.c, area.a, area.b, area.i), (square().c, square().a, square().b, square().i));
    assert!(r.finish().is_ok());
  }
}
