use glam::Vec3;

use crate::raytracer::ray::Ray;
use crate::raytracer::render::EPS;
use crate::raytracer::scene::Scene;
use crate::raytracer::shape::Hit;
use crate::network::wire::{Reader, WireResult, Writer}; // encode and decode below

// INVLD will later expand by mirror coefficient, transperency, and index of refraction
// no "new" implementaiton, since I can simply assign these values directly in the main.rs
pub struct Material {
  pub k_d: Vec3, // diffuse color
  pub k_s: Vec3, // specular color
  pub p: f32,    // phong exponent (shininess), the bigger the value -> the smaller the highlight
// k_a = k_d
}

// mirror (lecture 9 slide 15) and glossy reflection. Uses its own struct, set on a
// shape with set_mirror like set_texture, so a Material { .. } never has to mention it
// (mainly for combatibility purposes)

#[derive(Clone, Copy)]
pub struct Mirror {
  pub k_m: Vec3, // mirror coefficient, (1, 1, 1) is a perfect mirror, 0 is not a mirror
  pub a: f32,    // glossy blur, where width of the square the mirror direction is jittered over, 0 = sharp
}

impl Mirror {
  pub const NONE: Mirror = Mirror { k_m: Vec3::ZERO, a: 0.0 };
}

// value for ambient lighting, note that k_a = k_d from lecture 8 page 13
pub const I_A: Vec3 = Vec3::splat(0.1);

// the color at a hit point (with blinn-phong shading and hard shadows), defined by:
// L = k_a * I_a + sum of all lights in scene [ k_d * I max(0, n.l) + k_s I max(0, n.h)^p ]
pub fn shade_pixel(scene: &Scene, ray: &Ray, hit: &Hit) -> Vec3 {

  // load hit infromation for equations
  let m = hit.material;
  let p = hit.p;
  let n = hit.n;
  let v = -ray.get_direction(); // unit vector from p toward the eye
  let k_d = hit.k_d;            // m.k_d, or the texel on a textured sphere

  // init color with ambient term, added only once to the total
  let mut color = k_d * I_A;


  for light in scene.lights() {
    // lecture 9 slide 14, iterative shadow test for each light in the scene 
    let to_light = light.pos - p;
    let t_light = to_light.length(); 
    let l = to_light / t_light;      // unit vector from hit point toward the light
    
    let shadow_ray = Ray::new(p, l);
    if scene.any_hit(&shadow_ray, EPS, t_light) { continue; }

    let h = (v + l).normalize(); // half vector, halfway between v and l
    color += k_d * light.i * n.dot(l).max(0.0);             // diffuse
    color += m.k_s * light.i * n.dot(h).max(0.0).powf(m.p); // specular
  }

  // clamp to [0, 1] 
  color.clamp(Vec3::ZERO, Vec3::ONE)
}

// compact form for the render servers (wire.rs)
impl Material {
  pub fn encode(&self, w: &mut Writer) {
    w.vec3(self.k_d);
    w.vec3(self.k_s);
    w.f32(self.p);
  }

  pub fn decode(r: &mut Reader) -> WireResult<Self> {
    Ok(Self { k_d: r.vec3()?, k_s: r.vec3()?, p: r.f32()? })
  }
}

impl Mirror {
  pub fn encode(&self, w: &mut Writer) {
    w.vec3(self.k_m);
    w.f32(self.a);
  }

  pub fn decode(r: &mut Reader) -> WireResult<Self> {
    Ok(Self { k_m: r.vec3()?, a: r.f32()? })
  }
}



// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;
  use crate::raytracer::light::Light;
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

  const K_D: Vec3 = Vec3::new(0.4, 0.2, 0.1);
  const WHITE: Vec3 = Vec3::new(0.5, 0.5, 0.5); // intensity of the test lights

  fn matte() -> Material {
    Material { k_d: K_D, k_s: Vec3::ZERO, p: 1.0 }
  }

  fn shiny(p: f32) -> Material {
    Material { k_d: K_D, k_s: Vec3::splat(0.5), p }
  }

  // ground plane y = 0 facing up, with the given material and lights
  fn ground_scene(material: Material, lights: &[(Vec3, Vec3)]) -> Scene {
    let mut scene = Scene::new();
    scene.add(Plane::new(Vec3::ZERO, Vec3::Y, material));
    for &(position, intensity) in lights {
      scene.add_light(Light { pos: position, i: intensity });
    }
    scene
  }

  // a viewing ray from the eye toward a point
  fn look(eye: Vec3, at: Vec3) -> Ray {
    Ray::new(eye, at - eye)
  }

  // the whole pipeline for one ray: nearest hit, then shade it
  fn shade(scene: &Scene, ray: &Ray) -> Vec3 {
    let hit = scene.nearest_hit(ray, EPS, f32::INFINITY).expect("ray should hit something");
    shade_pixel(scene, ray, &hit)
  }

  // eye used by most tests: up and back from the origin, looking at it
  fn eye_ray() -> Ray {
    look(Vec3::new(0.0, 3.0, 4.0), Vec3::ZERO)
  }

  #[test]
  fn no_lights_leaves_only_the_ambient_term() {
    let scene = ground_scene(matte(), &[]);
    assert_vec3_eq(shade(&scene, &eye_ray()), K_D * I_A);
  }

  #[test]
  fn light_straight_overhead_gives_the_full_diffuse_term() {
    // l == n, so n . l = 1 and the diffuse term is just kd * I
    let scene = ground_scene(matte(), &[(Vec3::new(0.0, 5.0, 0.0), WHITE)]);
    assert_vec3_eq(shade(&scene, &eye_ray()), K_D * I_A + K_D * WHITE);
  }

  #[test]
  fn diffuse_falls_off_with_the_cosine_of_the_light_angle() {
    // light 60 degrees away from the normal: n . l = cos 60 = 0.5
    let (sin, cos) = 60f32.to_radians().sin_cos();
    let scene = ground_scene(matte(), &[(10.0 * Vec3::new(sin, cos, 0.0), WHITE)]);
    assert_vec3_eq(shade(&scene, &eye_ray()), K_D * I_A + K_D * WHITE * 0.5);
  }

  #[test]
  fn distance_to_the_light_does_not_change_the_brightness() {
    // only the direction to the light is in the equation, so moving the
    // light further out along the same line changes nothing
    let near = ground_scene(matte(), &[(Vec3::new(1.0, 2.0, 0.5), WHITE)]);
    let far = ground_scene(matte(), &[(Vec3::new(10.0, 20.0, 5.0), WHITE)]);
    assert_vec3_eq(shade(&near, &eye_ray()), shade(&far, &eye_ray()));
  }

  #[test]
  fn light_below_the_surface_adds_nothing() {
    // n . l is negative here. Without the max(0, ...) it would subtract
    // from the ambient term instead of just contributing nothing.
    let scene = ground_scene(matte(), &[(Vec3::new(0.0, -5.0, 0.0), WHITE)]);
    assert_vec3_eq(shade(&scene, &eye_ray()), K_D * I_A);
  }

  #[test]
  fn lambert_looks_the_same_from_every_viewpoint() {
    // no specular color means v never matters: same point, two eyes, one color
    let scene = ground_scene(matte(), &[(Vec3::new(2.0, 5.0, 1.0), WHITE)]);
    let from_front = look(Vec3::new(0.0, 3.0, 4.0), Vec3::ZERO);
    let from_side = look(Vec3::new(-6.0, 1.0, 0.5), Vec3::ZERO);
    assert_vec3_eq(shade(&scene, &from_front), shade(&scene, &from_side));
  }

  #[test]
  fn specular_term_is_full_strength_in_the_mirror_configuration() {
    // Eye and light mirror each other about the normal, so the half
    // vector is exactly n: n . h = 1, and 1^p = 1 whatever p is. That
    // leaves ks * I on top of the diffuse term (n . l = 0.8 here).
    let light = (Vec3::new(3.0, 4.0, 0.0), WHITE);
    let eye = look(Vec3::new(-3.0, 4.0, 0.0), Vec3::ZERO);
    let expected = K_D * I_A + K_D * WHITE * 0.8 + Vec3::splat(0.5) * WHITE;

    for p in [1.0, 10.0, 1000.0] {
      let scene = ground_scene(shiny(p), &[light]);
      assert_vec3_eq(shade(&scene, &eye), expected);
    }
  }

  #[test]
  fn highlight_has_the_color_of_the_light_not_the_surface() {
    // A pure red surface gives no green or blue from its diffuse term, so
    // whatever green and blue show up must be the specular term: ks * I.
    let red = Material { k_d: Vec3::new(0.5, 0.0, 0.0), k_s: Vec3::splat(0.5), p: 50.0 };
    let scene = ground_scene(red, &[(Vec3::new(3.0, 4.0, 0.0), WHITE)]);
    let color = shade(&scene, &look(Vec3::new(-3.0, 4.0, 0.0), Vec3::ZERO));

    assert!((color.y - 0.25).abs() < 1e-4);
    assert!((color.z - 0.25).abs() < 1e-4);
  }

  #[test]
  fn bigger_exponent_makes_the_highlight_fall_off_faster() {
    // The eye is a little off the mirror direction, so n . h is a bit
    // under 1. Raising that to a bigger p leaves less of it - but never
    // less than the plain diffuse color.
    let light = (Vec3::new(3.0, 4.0, 0.0), WHITE);
    let eye = look(Vec3::new(-3.0, 3.0, 0.0), Vec3::ZERO);

    let diffuse_only = shade(&ground_scene(matte(), &[light]), &eye);
    let p_10 = shade(&ground_scene(shiny(10.0), &[light]), &eye);
    let p_1000 = shade(&ground_scene(shiny(1000.0), &[light]), &eye);

    assert!(p_10.x > p_1000.x, "p = 10 gave {} and p = 1000 gave {}", p_10, p_1000);
    assert!(p_1000.x >= diffuse_only.x);
  }

  #[test]
  fn two_lights_add_up() {
    let a = (Vec3::new(3.0, 4.0, 1.0), WHITE);
    let b = (Vec3::new(-2.0, 6.0, -3.0), Vec3::new(0.3, 0.2, 0.1));
    let ambient = K_D * I_A;

    let only_a = shade(&ground_scene(shiny(20.0), &[a]), &eye_ray()) - ambient;
    let only_b = shade(&ground_scene(shiny(20.0), &[b]), &eye_ray()) - ambient;
    let both = shade(&ground_scene(shiny(20.0), &[a, b]), &eye_ray()) - ambient;

    // the ambient term is added once, not once per light
    assert_vec3_eq(both, only_a + only_b);
  }

  #[test]
  fn colored_light_tints_the_surface_per_channel() {
    // kd and I multiply channel by channel: a light with no blue in it
    // can't get any blue back off the surface (beyond the ambient term)
    let no_blue = Vec3::new(0.6, 0.3, 0.0);
    let scene = ground_scene(matte(), &[(Vec3::new(0.0, 5.0, 0.0), no_blue)]);
    assert_vec3_eq(shade(&scene, &eye_ray()), K_D * I_A + K_D * no_blue);
  }

  #[test]
  fn blocked_light_leaves_only_the_ambient_term() {
    // a sphere sits right on the line between the shade point and the light
    let mut scene = ground_scene(matte(), &[(Vec3::new(0.0, 10.0, 0.0), WHITE)]);
    scene.add(Sphere::new(Vec3::new(0.0, 5.0, 0.0), 1.0, matte()));
    assert_vec3_eq(shade(&scene, &eye_ray()), K_D * I_A);
  }

  #[test]
  fn shape_beyond_the_light_does_not_cast_a_shadow() {
    // Same line, but now the sphere (y from 5 to 7) is past the light at
    // y = 3. It is on the shadow ray, just not between p and the light.
    let mut scene = ground_scene(matte(), &[(Vec3::new(0.0, 3.0, 0.0), WHITE)]);
    scene.add(Sphere::new(Vec3::new(0.0, 6.0, 0.0), 1.0, matte()));
    assert_vec3_eq(shade(&scene, &eye_ray()), K_D * I_A + K_D * WHITE);
  }

  #[test]
  fn each_light_gets_its_own_shadow_test() {
    // the sphere blocks the overhead light but not the one off to the
    // side, so the point is lit by exactly one of the two
    let overhead = (Vec3::new(0.0, 10.0, 0.0), WHITE);
    let side = (Vec3::new(8.0, 6.0, 0.0), WHITE);

    let mut scene = ground_scene(matte(), &[overhead, side]);
    scene.add(Sphere::new(Vec3::new(0.0, 5.0, 0.0), 1.0, matte()));

    let side_only = ground_scene(matte(), &[side]);
    assert_vec3_eq(shade(&scene, &eye_ray()), shade(&side_only, &eye_ray()));
  }

  #[test]
  fn surface_does_not_shadow_itself() {
    // Top of a sphere with the light straight above it. The shadow ray
    // starts on the sphere, and without the EPS it would hit that same
    // sphere at t ~= 0 and call the point shadowed (shadow acne).
    let mut scene = Scene::new();
    scene.add(Sphere::new(Vec3::ZERO, 1.0, matte()));
    scene.add_light(Light { pos: Vec3::new(0.0, 5.0, 0.0), i: WHITE });

    let ray = look(Vec3::new(0.0, 4.0, 3.0), Vec3::new(0.0, 1.0, 0.0));
    assert_vec3_eq(shade(&scene, &ray), K_D * I_A + K_D * WHITE);
  }

  #[test]
  fn color_is_clamped_to_one() {
    let white = Material { k_d: Vec3::ONE, k_s: Vec3::ONE, p: 10.0 };
    let scene = ground_scene(white, &[(Vec3::new(0.0, 5.0, 0.0), Vec3::splat(5.0))]);
    assert_vec3_eq(shade(&scene, &eye_ray()), Vec3::ONE);
  }
}
