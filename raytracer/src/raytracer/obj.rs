use std::collections::HashMap;
use std::fs;

use glam::Vec3;

use crate::raytracer::material::Material;
use crate::raytracer::polymesh::Polymesh;

// reads the file, then builds the mesh with parse_obj
pub fn load_obj(path: &str, material: Material) -> Polymesh {
  // basic error handling for incorrect file path
  let read = fs::read_to_string(path); // the whole file as one String, or the reason it couldn't be read
  let text = match read {
    Ok(text) => text,
    Err(err) => panic!("Unable to read {path}: {err}"),
  };
  parse_obj(&text, material)
}

// the minimal loader from lecture 11 slide 35 + vn lines + normal indices (slide 34)
pub fn parse_obj(text: &str, material: Material) -> Polymesh {
  let mut positions = Vec::new();    // the v lines
  let mut file_normals = Vec::new(); // the vn lines
  let mut vertices = Vec::new();
  let mut triangles = Vec::new();
  let mut normals = Vec::new();
  let mut new_index: HashMap<(u32, Option<u32>), u32> = HashMap::new(); // (v, vn) -> index in vertices

  for line in text.lines() {
    // drop comments (there are apparently two at the top of blender file), 
    //    but I'll assume we could encounter more later on for custom + my own notes
    let line = line.split('#').next().unwrap();
    let mut w = line.split_whitespace();

    match w.next() {
      Some("v") => {
        let p: Vec<f32> = w.map(|s| s.parse().unwrap()).collect();
        positions.push(Vec3::new(p[0], p[1], p[2]));
      }
      // some templates researched don't have it, so they will be calculated in missing_normals
      Some("vn") => { 
        let n: Vec<f32> = w.map(|s| s.parse().unwrap()).collect();
        file_normals.push(Vec3::new(n[0], n[1], n[2]));
      }

      Some("f") => {
        let mut idx: Vec<u32> = Vec::new(); // unlike lecture slide 35, loaded with more parsing

        for corner in w {
          // "7/3/2" -> "7", "3", "2" like w.map(|s| s.split('/'))
          let mut parts = corner.split('/');                   
          let v = parts.next().unwrap().parse::<u32>().unwrap() - 1;   // 1-based -> 0-based, avoiding off-by-one bug
          // skips vt (next took v, so it was on vt), None if no normal
          let vn = parts.nth(1).map(|s| s.parse::<u32>().unwrap() - 1); 
          // one vertex for every distinct (v, vn) pair, so a position with 2 normals becomes 2 vertices
          let i = *new_index.entry((v, vn)).or_insert_with(|| {
            vertices.push(positions[v as usize]);
            if let Some(vn) = vn { normals.push(file_normals[vn as usize]); }
            vertices.len() as u32 - 1
          });

          idx.push(i);
        }

        for i in 1..idx.len() - 1 { // fan: polygon -> triangles
          triangles.push([idx[0], idx[i], idx[i + 1]]);
        }
      }

      _ => {} // vt, #, g, usemtl ... ignored for now
    }
  }

  // no vn in the file (or not on every corner) -> compute them, lecture 12 slide 32
  let missing_normals = normals.len() != vertices.len();
  let mut mesh = Polymesh::new(vertices, triangles, normals, material);
  if missing_normals {
    mesh.compute_vertex_normals();
  }

  mesh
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

  fn material() -> Material {
    Material { k_d: Vec3::new(1.0, 1.0, 1.0), k_s: Vec3::ZERO, p: 1.0 }
  }

  fn parse(text: &str) -> Polymesh {
    parse_obj(text, material())
  }

  // lecture 11 slide 33, as written there
  const PYRAMID: &str = "\
# pyramid.obj - 5 vertices, 6 triangles
v -1.0  0.0   1.0      # 1
v  1.0  0.0   1.0      # 2
v  1.0  0.0  -1.0      # 3
v -1.0  0.0  -1.0      # 4
v  0.0  1.5   0.0      # 5  (apex)
f 1 4 3                # base (2 triangles)
f 1 3 2
f 1 2 5                # sides, CCW outside
f 2 3 5
f 3 4 5
f 4 1 5
";

  // one triangle facing +z, then a second one sharing the edge v1-v2 but facing +y
  const HARD_EDGE: &str = "\
v 0 0 0
v 1 0 0
v 0 1 0
v 0 0 -1
vn 0 0 1
vn 0 1 0
f 1//1 2//1 3//1
f 1//2 2//2 4//2
";

  #[test]
  fn reads_the_lecture_pyramid() {
    let mesh = parse(PYRAMID);
    assert_eq!(mesh.triangle_count(), 6);
    // f 1 4 3 -> v1, v4, v3 once the 1-based indices are shifted
    let [a, b, c] = mesh.corners(0);
    assert_vec3_eq(a, Vec3::new(-1.0, 0.0, 1.0));
    assert_vec3_eq(b, Vec3::new(-1.0, 0.0, -1.0));
    assert_vec3_eq(c, Vec3::new(1.0, 0.0, -1.0));
  }

  #[test]
  fn file_without_normals_gets_smooth_vertex_normals() {
    let mesh = parse(PYRAMID);
    // the apex is surrounded by the 4 sides, so their sum points straight up
    let [_, _, apex_n] = mesh.corner_normals(2);
    assert_vec3_eq(apex_n, Vec3::Y);
    // the base corners are shared with the sides, so they lean away from straight down
    let [base_n, _, _] = mesh.corner_normals(0);
    assert!(base_n.dot(-Vec3::Y) < 0.99);
  }

  #[test]
  fn position_with_two_normals_becomes_two_vertices() {
    let mesh = parse(HARD_EDGE);
    // v1 starts both triangles, with a different vn in each
    let [p_first, _, _] = mesh.corners(0);
    let [p_second, _, _] = mesh.corners(1);
    assert_vec3_eq(p_first, p_second);
    let [n_first, _, _] = mesh.corner_normals(0);
    let [n_second, _, _] = mesh.corner_normals(1);
    assert_vec3_eq(n_first, Vec3::Z);
    assert_vec3_eq(n_second, Vec3::Y);
  }

  #[test]
  fn texture_coordinates_are_skipped_in_every_face_style() {
    let header = "v 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nvn 0 0 1\n";
    for face in ["f 1/1/1 2/2/1 3/3/1", "f 1//1 2//1 3//1"] {
      let mesh = parse(&format!("{header}{face}\n"));
      assert_vec3_eq(mesh.corner_normals(0)[1], Vec3::Z);
    }
    for face in ["f 1/1 2/2 3/3", "f 1 2 3"] {
      let mesh = parse(&format!("{header}{face}\n"));
      assert_vec3_eq(mesh.corner_normals(0)[1], Vec3::Z); // computed from the face instead
    }
  }

  #[test]
  fn faces_missing_some_normals_get_computed_ones() {
    let mesh = parse("v 0 0 0\nv 1 0 0\nv 0 1 0\nvn 0 1 0\nf 1//1 2//1 3//1\nf 1 2 3\n");
    for t in 0..mesh.triangle_count() {
      assert_vec3_eq(mesh.corner_normals(t)[0], Vec3::Z); // the vn (0 1 0) was replaced
    }
  }

  #[test]
  fn quad_is_split_into_two_triangles() {
    let mesh = parse("v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf 1 2 3 4\n");
    assert_eq!(mesh.triangle_count(), 2);
    assert_vec3_eq(mesh.corners(1)[1], Vec3::new(1.0, 1.0, 0.0)); // second triangle is v1 v3 v4
  }

  #[test]
  fn other_lines_are_ignored() {
    let text = "# Blender 4.2\nmtllib scene.mtl\no Vase\ng group\n\n   \nv 0 0 0\nv 1 0 0\nv 0 1 0\nusemtl clay\ns off\nl 1 2\nf 1 2 3\n";
    assert_eq!(parse(text).triangle_count(), 1);
  }

  #[test]
  #[should_panic(expected = "Unable to read")]
  fn missing_file_panics() {
    load_obj("models/does-not-exist.obj", material());
  }

  #[test]
  fn reads_the_blender_export_of_suzanne() {
    let mesh = load_obj("models/suzanne.obj", material());
    assert_eq!(mesh.triangle_count(), 3936);
    // shade smooth -> the vn from blender should lean the same way as the faces they belong to
    for t in 0..mesh.triangle_count() {
      for n in mesh.corner_normals(t) {
        assert!((n.length() - 1.0).abs() < 1e-3);
        assert!(n.dot(mesh.face_normal(t)) > 0.0, "triangle {t} has a normal pointing into the head");
      }
    }
  }
}
