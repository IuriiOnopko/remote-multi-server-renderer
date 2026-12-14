use std::f32::consts::{FRAC_PI_2, PI};

use glam::Vec3;

use crate::raytracer::material::{Material, Mirror}; // Mirror for set_mirror
use crate::raytracer::shape::{LocalHit, Shape, Transform};
use crate::network::wire::{Reader, WireResult, Writer}; // encode and decode below

// mesh from lecture 11 slide 21 + material + transform
pub struct Polymesh {
  transform: Transform,
  vertices: Vec<Vec3>,      // vertex table
  triangles: Vec<[u32; 3]>, // index table
  normals: Vec<Vec3>,       // normal table, empty means flat shading
  material: Material,
  mirror: Mirror,           // e.g. a glossy table top
}

// the Hit from lecture 12 slide 5, with p being left out, since Shape::hit works it out in world space
struct TriangleHit {
  t: f32,
  beta: f32,
  gamma: f32,
  tri: usize, // which triangle
}

impl Polymesh {
  // normals has to be one per vertex (same length as vertices), or empty
  pub fn new(vertices: Vec<Vec3>, triangles: Vec<[u32; 3]>, normals: Vec<Vec3>, material: Material) -> Self {
    Self { transform: Transform::identity(), vertices, triangles, normals, material, mirror: Mirror::NONE }
  }

  // same as Sphere::set_mirror
  pub fn set_mirror(&mut self, mirror: Mirror) {
    self.mirror = mirror;
  }

  pub fn triangle_count(&self) -> usize {
    self.triangles.len()
  }

  // the three points of triangle t, lecture 11 slide 21
  pub fn corners(&self, t: usize) -> [Vec3; 3] {
    let [i, j, k] = self.triangles[t];
    [self.vertices[i as usize], self.vertices[j as usize], self.vertices[k as usize]]
  }

  // the three vertex normals of triangle t, same indices but into the normal table
  pub fn corner_normals(&self, t: usize) -> [Vec3; 3] {
    let [i, j, k] = self.triangles[t];
    [self.normals[i as usize], self.normals[j as usize], self.normals[k as usize]]
  }

  // lecture 11 slide 27
  pub fn face_normal(&self, t: usize) -> Vec3 {
    let [a, b, c] = self.corners(t);
    (b - a).cross(c - a).normalize() // CCW (a, b, c) -> points out
  }

  // lecture 11 slide 27, for .obj files without vn lines
  pub fn compute_vertex_normals(&mut self) {
    let mut n = vec![Vec3::ZERO; self.vertices.len()];
    for (t, tri) in self.triangles.iter().enumerate() {
      let [a, b, c] = self.corners(t);
      let fnorm = (b - a).cross(c - a);         // NOT normalized: length = 2 x area
      for &v in tri { n[v as usize] += fnorm; }  // every corner collects its face
    }
    self.normals = n.iter().map(|v| v.normalize()).collect();
  }

  // lecture 12 slide 16
  fn shading_normal(&self, h: &TriangleHit) -> Vec3 {
    if self.normals.is_empty() { // flat shading
      return self.face_normal(h.tri);
    }
    let [na, nb, nc] = self.corner_normals(h.tri);
    let alpha = 1.0 - h.beta - h.gamma;
    let n = alpha * na + h.beta * nb + h.gamma * nc;
    n.normalize() // the blend is < 1 long
  }

  // ---------------- hardcoded test meshes ----------------

  // pyramid from lecture 11 slide 33 with hard edges. Every triangle gets its own 3 vertices
  // with the face normal on them (lecture 12 slide 26), so the apex is in the vertex table 4 times
  pub fn pyramid(material: Material) -> Self {
    let points = [
      Vec3::new(-1.0, 0.0, 1.0),  // p0
      Vec3::new(1.0, 0.0, 1.0),   // p1
      Vec3::new(1.0, 0.0, -1.0),  // p2
      Vec3::new(-1.0, 0.0, -1.0), // p3
      Vec3::new(0.0, 1.5, 0.0),   // p4, apex
    ];

    let faces = [[0, 3, 2], [0, 2, 1], [0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4]]; // base (2 triangles), then sides
    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    let mut normals = Vec::new();

    for [i, j, k] in faces {
      let (a, b, c) = (points[i], points[j], points[k]);
      let n = (b - a).cross(c - a).normalize(); // face normal
      let first = vertices.len() as u32;
      vertices.extend([a, b, c]);
      normals.extend([n, n, n]);
      triangles.push([first, first + 1, first + 2]);
    }

    Self::new(vertices, triangles, normals, material)
  }

  // several connected triangles bent into half a cylinder (radius 1, height 2, facing +z)
  // smooth has one normal per vertex, the exact normal of the cylinder (lecture 12 slide 32)
  // not smooth has no normals, every triangle is shaded with its face normal
  pub fn curved_strip(material: Material, smooth: bool) -> Self {
    const PANELS: u32 = 6;            // flat strips going around the half cylinder
    const COLUMNS: u32 = PANELS + 1;  // the vertical edges of the panels, both ends included, so one more than the panels

    let mut vertices = Vec::new();
    let mut normals = Vec::new();

    // every column is a bottom vertex and a top vertex at the same angle
    for column in 0..COLUMNS {
      let theta = -FRAC_PI_2 + PI * column as f32 / PANELS as f32; // -90 to 90 degrees around y
      let n = Vec3::new(theta.sin(), 0.0, theta.cos()); // radius is 1, so the point is also the normal

      let bottom = n;
      let top = n + Vec3::new(0.0, 2.0, 0.0);
      vertices.push(bottom); // vertex 2 * column
      vertices.push(top);    // vertex 2 * column + 1

      if smooth {
        normals.push(n); // the bottom and top share the same normal
        normals.push(n);
      }
    }

    // every panel is two triangles between its left column and its right column
    let mut triangles = Vec::new();
    for panel in 0..PANELS {
      let left = panel;
      let right = panel + 1;

      let bottom_left = 2 * left;
      let top_left = 2 * left + 1;
      let bottom_right = 2 * right;
      let top_right = 2 * right + 1;

      triangles.push([bottom_left, bottom_right, top_right]);
      triangles.push([bottom_left, top_right, top_left]);
    }

    Self::new(vertices, triangles, normals, material)
  }
}

// lecture 12 slide 10
fn hit_triangle(a: Vec3, b: Vec3, c: Vec3, e: Vec3, d: Vec3, t_min: f32, t_max: f32) -> Option<(f32, f32, f32)> {
  let e1 = b - a; // the two edge vectors
  let e2 = c - a;
  let p = d.cross(e2);
  let det = e1.dot(p);                 // determinant of the 3x3 system
  if det.abs() < 1e-8 { return None; }      // ray parallel to the triangle
  let inv = 1.0 / det;
  let s = e - a;
  let beta = s.dot(p) * inv;
  if beta < 0.0 || beta > 1.0 { return None; }
  let q = s.cross(e1);
  let gamma = d.dot(q) * inv;
  if gamma < 0.0 || beta + gamma > 1.0 { return None; }
  let t = e2.dot(q) * inv;
  if t < t_min || t > t_max { return None; }
  Some((t, beta, gamma))
}

impl Shape for Polymesh {
  fn transform(&self) -> &Transform {
    &self.transform
  }

  fn transform_mut(&mut self) -> &mut Transform {
    &mut self.transform
  }

  fn material(&self) -> &Material {
    &self.material
  }

  // lecture 12 slide 5, linear search over every triangle, keeping the nearest hit
  fn hit_local(&self, e: Vec3, d: Vec3, t_min: f32, t_max: f32) -> Option<LocalHit> {
    let mut best: Option<TriangleHit> = None;
    let mut closest = t_max;

    for t in 0..self.triangle_count() {
      let [a, b, c] = self.corners(t);
      if let Some((th, beta, gamma)) = hit_triangle(a, b, c, e, d, t_min, closest) {
        closest = th; // only nearer hits from now on
        best = Some(TriangleHit { t: th, beta, gamma, tri: t });
      }
    }

    let h = best?; // missed every triangle
    Some(LocalHit { t: h.t, n: self.shading_normal(&h) })
  }

  // what set_mirror set, Mirror::NONE otherwise
  fn mirror(&self) -> Mirror {
    self.mirror
  }

  // tag, transform, material, mirror, then the three tables, each with its length first
  fn encode(&self, w: &mut Writer) {
    w.u8(Polymesh::TAG);
    self.transform.encode(w);
    self.material.encode(w);
    self.mirror.encode(w);
    w.u32(self.vertices.len() as u32);
    for &v in &self.vertices {
      w.vec3(v);
    }
    w.u32(self.triangles.len() as u32);
    for tri in &self.triangles {
      for &i in tri {
        w.u32(i);
      }
    }
    w.u32(self.normals.len() as u32);
    for &n in &self.normals {
      w.vec3(n);
    }
  }

  // the mesh's own triangles
  fn preview(&self) -> Vec<[Vec3; 3]> {
    (0..self.triangle_count()).map(|t| self.corners(t)).collect()
  }
}

// the reverse of encode for Scene::decode (the tag was already read there)
impl Polymesh {
  pub const TAG: u8 = 3;

  pub fn decode(r: &mut Reader) -> WireResult<Self> {
    let transform = Transform::decode(r)?;
    let material = Material::decode(r)?;
    let mirror = Mirror::decode(r)?;

    let mut vertices = Vec::new();
    for _ in 0..r.count(12)? {
      vertices.push(r.vec3()?);
    }
    let mut triangles = Vec::new();
    for _ in 0..r.count(12)? {
      let tri = [r.u32()?, r.u32()?, r.u32()?];
      // an index past the vertex table would panic in corners() halfway through a render
      if tri.iter().any(|&i| i as usize >= vertices.len()) {
        return Err(format!("triangle {tri:?} points past the {} vertices", vertices.len()));
      }
      triangles.push(tri);
    }
    let mut normals = Vec::new();
    for _ in 0..r.count(12)? {
      normals.push(r.vec3()?);
    }
    if !normals.is_empty() && normals.len() != vertices.len() {
      return Err(format!("{} normals for {} vertices", normals.len(), vertices.len()));
    }

    Ok(Self { transform, vertices, triangles, normals, material, mirror })
  }
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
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

  // one triangle in the z = 0 plane, facing +z, with the given vertex normals
  fn one_triangle(normals: Vec<Vec3>) -> Polymesh {
    Polymesh::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![[0, 1, 2]], normals, material())
  }

  fn ray_down_z(x: f32, y: f32) -> Ray {
    Ray::new(Vec3::new(x, y, 5.0), Vec3::new(0.0, 0.0, -1.0))
  }

  #[test]
  fn hit_triangle_inside_returns_t_and_barycentrics() {
    let (t, beta, gamma) = hit_triangle(
      Vec3::ZERO, Vec3::X, Vec3::Y,
      Vec3::new(0.25, 0.5, 2.0), Vec3::new(0.0, 0.0, -1.0), 0.0, f32::INFINITY,
    ).expect("ray through the inside should hit");
    assert_f32_eq(t, 2.0);
    assert_f32_eq(beta, 0.25);  // weight of b = (1, 0, 0)
    assert_f32_eq(gamma, 0.5);  // weight of c = (0, 1, 0)
  }

  #[test]
  fn hit_triangle_outside_the_edges_misses() {
    let d = Vec3::new(0.0, 0.0, -1.0);
    // beta + gamma > 1, beta < 0, gamma < 0
    for e in [Vec3::new(0.6, 0.6, 1.0), Vec3::new(-0.1, 0.5, 1.0), Vec3::new(0.5, -0.1, 1.0)] {
      assert!(hit_triangle(Vec3::ZERO, Vec3::X, Vec3::Y, e, d, 0.0, f32::INFINITY).is_none());
    }
  }

  #[test]
  fn hit_triangle_parallel_ray_misses() {
    let hit = hit_triangle(Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::new(0.2, 0.2, 1.0), Vec3::X, 0.0, f32::INFINITY);
    assert!(hit.is_none());
  }

  #[test]
  fn hit_triangle_outside_t_range_misses() {
    let (a, b, c) = (Vec3::ZERO, Vec3::X, Vec3::Y);
    let e = Vec3::new(0.2, 0.2, 2.0);
    let d = Vec3::new(0.0, 0.0, -1.0);
    assert!(hit_triangle(a, b, c, e, d, 0.0, 1.5).is_none()); // too far
    assert!(hit_triangle(a, b, c, e, -d, 0.0, f32::INFINITY).is_none()); // behind
  }

  #[test]
  fn mesh_hit_keeps_the_nearest_triangle_whatever_the_order() {
    // same triangle at z = 0 and z = 1, the far one listed first
    let vertices = vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z, Vec3::new(1.0, 0.0, 1.0), Vec3::new(0.0, 1.0, 1.0)];
    let mesh = Polymesh::new(vertices, vec![[0, 1, 2], [3, 4, 5]], vec![], material());
    let hit = mesh.hit(&ray_down_z(0.2, 0.2), 0.0, f32::INFINITY).expect("should hit");
    assert_f32_eq(hit.t, 4.0);
    assert_vec3_eq(hit.p, Vec3::new(0.2, 0.2, 1.0));
  }

  #[test]
  fn mesh_hit_misses_when_every_triangle_misses() {
    let mesh = one_triangle(vec![]);
    assert!(mesh.hit(&ray_down_z(2.0, 2.0), 0.0, f32::INFINITY).is_none());
  }

  #[test]
  fn normal_is_the_weighted_average_of_the_vertex_normals() {
    let (na, nb, nc) = (Vec3::Z, Vec3::new(1.0, 0.0, 1.0).normalize(), Vec3::new(0.0, 1.0, 1.0).normalize());
    let mesh = one_triangle(vec![na, nb, nc]);
    // alpha = 0.25, beta = 0.25, gamma = 0.5
    let hit = mesh.hit(&ray_down_z(0.25, 0.5), 0.0, f32::INFINITY).expect("should hit");
    assert_vec3_eq(hit.n, (0.25 * na + 0.25 * nb + 0.5 * nc).normalize());
  }

  #[test]
  fn normal_close_to_a_vertex_is_close_to_that_vertex_normal() {
    let nb = Vec3::new(1.0, 0.0, 1.0).normalize();
    let mesh = one_triangle(vec![Vec3::Z, nb, Vec3::Z]);
    let hit = mesh.hit(&ray_down_z(0.99999, 0.000001), 0.0, f32::INFINITY).expect("should hit");
    assert_vec3_eq(hit.n, nb);
  }

  #[test]
  fn mesh_without_normals_uses_the_face_normal() {
    let mesh = one_triangle(vec![]);
    let hit = mesh.hit(&ray_down_z(0.25, 0.5), 0.0, f32::INFINITY).expect("should hit");
    assert_vec3_eq(hit.n, Vec3::Z);
  }

  #[test]
  fn back_of_a_triangle_gets_its_normal_flipped_toward_the_ray() {
    let mesh = one_triangle(vec![]);
    let ray = Ray::new(Vec3::new(0.25, 0.25, -5.0), Vec3::Z);
    let hit = mesh.hit(&ray, 0.0, f32::INFINITY).expect("should hit");
    assert_vec3_eq(hit.n, -Vec3::Z);
  }

  #[test]
  fn pyramid_apex_is_in_four_vertices_with_four_normals() {
    let pyramid = Polymesh::pyramid(material());
    let apex = Vec3::new(0.0, 1.5, 0.0);
    let mut apex_normals = Vec::new();
    for t in 0..pyramid.triangle_count() {
      let corners = pyramid.corners(t);
      let normals = pyramid.corner_normals(t);
      for k in 0..3 {
        if corners[k] == apex { apex_normals.push(normals[k]); }
      }
    }
    assert_eq!(apex_normals.len(), 4);
    for i in 0..4 {
      for j in i + 1..4 {
        assert!(apex_normals[i].dot(apex_normals[j]) < 0.99, "apex normals {i} and {j} should differ");
      }
    }
  }

  #[test]
  fn pyramid_normals_are_the_face_normals() {
    let pyramid = Polymesh::pyramid(material());
    assert_eq!(pyramid.triangle_count(), 6);
    for t in 0..pyramid.triangle_count() {
      for n in pyramid.corner_normals(t) {
        assert_vec3_eq(n, pyramid.face_normal(t));
      }
    }
  }

  #[test]
  fn pyramid_front_face_is_lit_from_the_front() {
    let pyramid = Polymesh::pyramid(material());
    let hit = pyramid.hit(&Ray::new(Vec3::new(0.0, 0.5, 5.0), -Vec3::Z), 0.0, f32::INFINITY).expect("should hit");
    assert_vec3_eq(hit.n, Vec3::new(0.0, 2.0, 3.0).normalize());
  }

  #[test]
  fn curved_strip_faces_and_normals_point_outward() {
    let strip = Polymesh::curved_strip(material(), true);
    assert_eq!(strip.triangle_count(), 12);
    for t in 0..strip.triangle_count() {
      let [a, b, c] = strip.corners(t);
      let outward = ((a + b + c) / 3.0) * Vec3::new(1.0, 0.0, 1.0); // from the cylinder's axis to the face
      assert!(strip.face_normal(t).dot(outward) > 0.0, "triangle {t} is wound inward");
      for n in strip.corner_normals(t) {
        assert!(n.dot(strip.face_normal(t)) > 0.9);
      }
    }
  }

  #[test]
  fn smooth_strip_normal_differs_from_the_flat_one_off_center() {
    let flat = Polymesh::curved_strip(material(), false);
    let smooth = Polymesh::curved_strip(material(), true);
    let ray = Ray::new(Vec3::new(0.2, 1.0, 5.0), -Vec3::Z);
    let n_flat = flat.hit(&ray, 0.0, f32::INFINITY).expect("should hit").n;
    let n_smooth = smooth.hit(&ray, 0.0, f32::INFINITY).expect("should hit").n;
    assert!(n_flat.dot(n_smooth) < 0.9999);
    // the smooth one bends toward +x, the way the cylinder does at x = 0.2
    assert!(n_smooth.x > 0.0);
  }

  #[test]
  fn compute_vertex_normals_on_a_flat_patch_points_every_normal_up() {
    // the 4 triangle mesh from lecture 11 slide 22
    let vertices = vec![
      Vec3::new(0.0, 0.0, 0.0), Vec3::new(2.0, 0.0, 0.0), Vec3::new(4.0, 0.0, 0.0),
      Vec3::new(1.0, 1.8, 0.0), Vec3::new(3.0, 1.8, 0.0), Vec3::new(2.0, 3.6, 0.0),
    ];
    let triangles = vec![[0, 1, 3], [1, 4, 3], [1, 2, 4], [3, 4, 5]];
    let mut mesh = Polymesh::new(vertices, triangles, vec![], material());
    mesh.compute_vertex_normals();
    for t in 0..mesh.triangle_count() {
      for n in mesh.corner_normals(t) {
        assert_vec3_eq(n, Vec3::Z);
      }
    }
  }

  #[test]
  fn compute_vertex_normals_averages_the_faces_at_a_shared_vertex() {
    // two faces meeting at a right angle along the edge v0-v1
    let vertices = vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z];
    let triangles = vec![
      [0, 1, 2], // faces +z
      [0, 3, 1], // faces +y
    ];
    let mut mesh = Polymesh::new(vertices, triangles, vec![], material());
    mesh.compute_vertex_normals();
    let [n0, _, n2] = mesh.corner_normals(0);
    assert_vec3_eq(n0, Vec3::new(0.0, 1.0, 1.0).normalize()); // shared, halfway
    assert_vec3_eq(n2, Vec3::Z);                               // only in the first face
  }

  #[test]
  fn translated_mesh_is_hit_where_it_was_moved() {
    let mut mesh = one_triangle(vec![]);
    mesh.transform_mut().set_translate(Vec3::new(10.0, 0.0, -2.0));
    assert!(mesh.hit(&ray_down_z(0.25, 0.25), 0.0, f32::INFINITY).is_none());
    let hit = mesh.hit(&ray_down_z(10.25, 0.25), 0.0, f32::INFINITY).expect("should hit");
    assert_f32_eq(hit.t, 7.0);
    assert_vec3_eq(hit.p, Vec3::new(10.25, 0.25, -2.0));
  }

  fn encode_decode(mesh: &Polymesh) -> WireResult<Polymesh> {
    let mut w = Writer::new();
    mesh.encode(&mut w);
    let mut r = Reader::new(&w.bytes);
    assert_eq!(r.u8(), Ok(Polymesh::TAG));
    let decoded = Polymesh::decode(&mut r)?;
    r.finish()?;
    Ok(decoded)
  }

  #[test]
  fn decoded_mesh_hits_exactly_like_the_original() {
    for smooth in [false, true] {
      let mut mesh = Polymesh::curved_strip(material(), smooth);
      mesh.set_mirror(Mirror { k_m: Vec3::splat(0.25), a: 0.25 });
      mesh.transform_mut().set_rotation(Vec3::new(0.0, 0.5, 0.0));
      let decoded = encode_decode(&mesh).unwrap();
      assert_eq!(decoded.triangle_count(), mesh.triangle_count());

      let ray = Ray::new(Vec3::new(0.15, 1.0, 5.0), Vec3::new(0.05, 0.0, -1.0));
      let (a, b) = (mesh.hit(&ray, 0.0, f32::INFINITY).unwrap(), decoded.hit(&ray, 0.0, f32::INFINITY).unwrap());
      assert_eq!((a.t, a.n, a.mirror.k_m), (b.t, b.n, b.mirror.k_m));
    }
  }

  #[test]
  fn triangle_pointing_past_the_vertices_is_rejected() {
    // a real mesh, then its last index bumped past the end of the vertex table
    let mesh = one_triangle(vec![]);
    let mut w = Writer::new();
    mesh.encode(&mut w);
    let normals_count = w.bytes.len() - 4;
    let last_index = normals_count - 4;
    w.bytes[last_index..normals_count].copy_from_slice(&3u32.to_le_bytes());
    let mut r = Reader::new(&w.bytes[1..]);
    assert!(Polymesh::decode(&mut r).is_err());
  }

  #[test]
  fn preview_is_the_mesh_itself() {
    let mesh = Polymesh::pyramid(material());
    let triangles = mesh.preview();
    assert_eq!(triangles.len(), mesh.triangle_count());
    assert_eq!(triangles[3], mesh.corners(3));
  }
}
