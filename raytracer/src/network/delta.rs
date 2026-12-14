use std::collections::{HashMap, VecDeque};
use std::fs;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use glam::{DMat3, DVec3, Vec3};

use crate::network::wire::{Reader, WireResult, Writer};
use crate::raytracer::light::{AreaLight, Light};
use crate::raytracer::material::{Material, Mirror};
use crate::raytracer::plane::Plane;
use crate::raytracer::polymesh::Polymesh;
use crate::raytracer::shape::Transform;
use crate::raytracer::sphere::Sphere;

// only what changed since a scene a server already has. a scene's bytes (Scene::encode) come
// apart into parts: the background, every shape, the lights. a patch says, for each part of the new
// scene, which old part it is and which of its bytes changed. when a mesh's vertices all moved the same
// way (its .obj exported again after moving it in blender), the patch has a matrix instead of the new
// vertices: translate, rotate and scale fitted to the old and new positions, and the rows it applies to

const GAP: usize = 8;         // changed bytes closer than this go in one splice (a splice costs 8 bytes itself)
const MIN_ROWS: usize = 8;    // fewest vertex rows a matrix is fitted to, fewer are cheaper as bytes
const POINT_TOL: f32 = 1e-5;  // how far a moved vertex may land from its new place, times the mesh's size
const NORMAL_TOL: f32 = 1e-3; // and a moved normal (blender writes normals with 4 decimals)
const KEEP_SCENES: usize = 8;   // whole scenes kept to make patches against, a few MB each
const KEEP_PATCHES: usize = 64; // patches kept in the store, small

// a 3 x 4 matrix, row by row: rotate and scale in the first three columns, translate in the last
pub type Matrix = [f32; 12];
const IDENTITY: Matrix = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];

// rows first..first + count of a mesh's vertex table (and its normal table) go through m
pub struct Move {
  pub first: u32,
  pub count: u32,
  pub m: Matrix,
}

enum Piece {
  Same(u32),                                                             // an old part as it was
  Changed { part: u32, moves: Vec<Move>, splices: Vec<(u32, Vec<u8>)> }, // an old part, rows moved, then bytes replaced
  New(Vec<u8>),                                                          // a part the old scene doesn't have
}

struct Patch {
  base: u64,   // fnv of the scene it applies to
  result: u64, // fnv of the scene it makes
  pieces: Vec<Piece>,
}

impl Patch {
  fn encode(&self) -> Vec<u8> {
    let mut w = Writer::new();
    w.u64(self.base);
    w.u64(self.result);
    w.u32(self.pieces.len() as u32);
    for piece in &self.pieces {
      match piece {
        Piece::Same(i) => {
          w.u8(0);
          w.u32(*i);
        }
        Piece::Changed { part, moves, splices } => {
          w.u8(1);
          w.u32(*part);
          w.u32(moves.len() as u32);
          for mv in moves {
            w.u32(mv.first);
            w.u32(mv.count);
            for v in mv.m {
              w.f32(v);
            }
          }
          w.u32(splices.len() as u32);
          for (at, bytes) in splices {
            w.u32(*at);
            w.bytes(bytes);
          }
        }
        Piece::New(bytes) => {
          w.u8(2);
          w.bytes(bytes);
        }
      }
    }
    w.bytes
  }

  fn decode(bytes: &[u8]) -> WireResult<Patch> {
    let mut r = Reader::new(bytes);
    let (base, result) = (r.u64()?, r.u64()?);
    let mut pieces = Vec::new();
    for _ in 0..r.count(5)? {
      pieces.push(match r.u8()? {
        0 => Piece::Same(r.u32()?),
        1 => {
          let part = r.u32()?;
          let mut moves = Vec::new();
          for _ in 0..r.count(56)? {
            let (first, count) = (r.u32()?, r.u32()?);
            let mut m = [0.0; 12];
            for v in &mut m {
              *v = r.f32()?;
            }
            moves.push(Move { first, count, m });
          }
          let mut splices = Vec::new();
          for _ in 0..r.count(8)? {
            splices.push((r.u32()?, r.bytes()?.to_vec()));
          }
          Piece::Changed { part, moves, splices }
        }
        2 => Piece::New(r.bytes()?.to_vec()),
        kind => return Err(format!("unknown patch piece {kind}")),
      });
    }
    r.finish()?;
    Ok(Patch { base, result, pieces })
  }
}

// ---- the parts of a scene ----

// where each part of a scene is: background and shape count, each shape, then all the lights
pub fn parts(scene: &[u8]) -> WireResult<Vec<Range<usize>>> {
  let mut r = Reader::new(scene);
  r.vec3()?;
  let shapes = r.count(1)?;
  let mut parts = vec![0..r.pos()];
  for _ in 0..shapes {
    // read the way Scene::decode reads it, to see where the shape ends
    let start = r.pos();
    match r.u8()? {
      Sphere::TAG => {
        Sphere::decode(&mut r)?;
      }
      Plane::TAG => {
        Plane::decode(&mut r)?;
      }
      Polymesh::TAG => {
        Polymesh::decode(&mut r)?;
      }
      tag => return Err(format!("unknown shape tag {tag}")),
    }
    parts.push(start..r.pos());
  }
  let start = r.pos();
  for _ in 0..r.count(24)? {
    Light::decode(&mut r)?;
  }
  for _ in 0..r.count(48)? {
    AreaLight::decode(&mut r)?;
  }
  r.finish()?;
  parts.push(start..scene.len());
  Ok(parts)
}

fn u32_at(bytes: &[u8], at: usize) -> Option<usize> {
  Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize)
}

// a mesh part's vertex rows (where they start, how many) and where its normal rows start (none: flat).
// none for a part that isn't a whole mesh, so a move never reaches past a mesh's tables
fn mesh_rows(part: &[u8]) -> Option<(usize, usize, Option<usize>)> {
  let mut r = Reader::new(part);
  if r.u8().ok()? != Polymesh::TAG {
    return None;
  }
  Transform::decode(&mut r).ok()?;
  Material::decode(&mut r).ok()?;
  Mirror::decode(&mut r).ok()?;
  let count = u32_at(part, r.pos())?;
  let vertices = r.pos() + 4;
  let triangles = u32_at(part, vertices + 12 * count)?;
  let normals = vertices + 12 * count + 4 + 12 * triangles;
  let normal_count = u32_at(part, normals)?;
  if part.len() != normals + 4 + 12 * normal_count {
    return None;
  }
  Some((vertices, count, (normal_count == count && count > 0).then_some(normals + 4)))
}

fn vec3_at(bytes: &[u8], at: usize) -> Vec3 {
  let f = |k: usize| f32::from_le_bytes(bytes[at + 4 * k..at + 4 * k + 4].try_into().unwrap());
  Vec3::new(f(0), f(1), f(2))
}

fn put_vec3(bytes: &mut [u8], at: usize, v: Vec3) {
  for (k, x) in [v.x, v.y, v.z].into_iter().enumerate() {
    bytes[at + 4 * k..at + 4 * k + 4].copy_from_slice(&x.to_le_bytes());
  }
}

fn read_rows(bytes: &[u8], at: usize, count: usize) -> Vec<Vec3> {
  (0..count).map(|k| vec3_at(bytes, at + 12 * k)).collect()
}

// ---- moving rows ----

// a vertex through the matrix: plain f32 math in a fixed order, so every machine gets the same bits
fn move_point(m: &Matrix, p: Vec3) -> Vec3 {
  Vec3::new(
    m[0] * p.x + m[1] * p.y + m[2] * p.z + m[3],
    m[4] * p.x + m[5] * p.y + m[6] * p.z + m[7],
    m[8] * p.x + m[9] * p.y + m[10] * p.z + m[11],
  )
}

// normals take the inverse transpose of the rotate and scale part (as Transform's normal_matrix). its
// rows are the cross products of that part's rows over the determinant, and only the determinant's sign
// matters once a normal is made unit again. none for a translate: the normals stay exactly as they are
fn normal_rows(m: &Matrix) -> Option<[Vec3; 3]> {
  if [m[0], m[1], m[2], m[4], m[5], m[6], m[8], m[9], m[10]] == [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0] {
    return None;
  }
  let a = [Vec3::new(m[0], m[1], m[2]), Vec3::new(m[4], m[5], m[6]), Vec3::new(m[8], m[9], m[10])];
  let rows = [a[1].cross(a[2]), a[2].cross(a[0]), a[0].cross(a[1])];
  let sign = if a[0].dot(rows[0]) < 0.0 { -1.0 } else { 1.0 };
  Some(rows.map(|row| row * sign))
}

fn move_normal(rows: &Option<[Vec3; 3]>, n: Vec3) -> Vec3 {
  match rows {
    Some(r) => Vec3::new(r[0].dot(n), r[1].dot(n), r[2].dot(n)).normalize_or(n),
    None => n,
  }
}

fn move_rows(part: &mut [u8], mv: &Move) -> WireResult<()> {
  let (vertices, count, normals) = mesh_rows(part).ok_or("a move for a part that isn't a mesh")?;
  let rows = mv.first as usize..mv.first as usize + mv.count as usize;
  if rows.end > count {
    return Err(format!("a move for rows {rows:?} of a mesh with {count}"));
  }
  let turn = normal_rows(&mv.m);
  for k in rows {
    let at = vertices + 12 * k;
    put_vec3(part, at, move_point(&mv.m, vec3_at(part, at)));
    if let Some(normals) = normals {
      let at = normals + 12 * k;
      put_vec3(part, at, move_normal(&turn, vec3_at(part, at)));
    }
  }
  Ok(())
}

// ---- finding the matrix ----

// a mesh's old rows p and new rows q (pn and qn its normals, empty for a flat mesh)
struct Rows {
  p: Vec<Vec3>,
  q: Vec<Vec3>,
  pn: Vec<Vec3>,
  qn: Vec<Vec3>,
  tol: f32,
}

// rows k of a table, or nothing for a flat mesh's empty normal table
fn window<'a>(v: &'a [Vec3], k: &Range<usize>) -> &'a [Vec3] {
  if v.is_empty() { v } else { &v[k.clone()] }
}

impl Rows {
  // every vertex of rows k lands within tol of its new place, and every normal within NORMAL_TOL
  fn fits(&self, m: &Matrix, k: &Range<usize>) -> bool {
    let close = |a: Vec3, b: Vec3, tol: f32| (a - b).abs().max_element() <= tol;
    let turn = normal_rows(m);
    self.p[k.clone()].iter().zip(&self.q[k.clone()]).all(|(&a, &b)| close(move_point(m, a), b, self.tol))
      && window(&self.pn, k).iter().zip(window(&self.qn, k)).all(|(&a, &b)| close(move_normal(&turn, a), b, NORMAL_TOL))
  }

  // a matrix for rows k, tried in order: nothing moved (Some(None), they're only rounded differently),
  // a translate, then translate + rotate + scale. none if no matrix fits
  fn fit(&self, k: &Range<usize>) -> Option<Option<Matrix>> {
    if self.fits(&IDENTITY, k) {
      return Some(None);
    }
    if k.len() < MIN_ROWS {
      return None;
    }
    let (p, q) = (&self.p[k.clone()], &self.q[k.clone()]);
    let mean = |v: &[Vec3]| v.iter().fold(DVec3::ZERO, |s, x| s + x.as_dvec3()) / v.len() as f64;
    let (pm, qm) = (mean(p), mean(q));
    let t = qm - pm;
    let shift = [1.0, 0.0, 0.0, t.x as f32, 0.0, 1.0, 0.0, t.y as f32, 0.0, 0.0, 1.0, t.z as f32];
    if self.fits(&shift, k) {
      return Some(Some(shift));
    }

    // least squares: a = d c^-1, with c the sum of (p - pm)(p - pm)^T and d the sum of (q - qm)(p - pm)^T
    let (mut c, mut d) = (DMat3::ZERO, DMat3::ZERO);
    for (a, b) in p.iter().zip(q) {
      let (x, y) = (a.as_dvec3() - pm, b.as_dvec3() - qm);
      c += DMat3::from_cols(x * x.x, x * x.y, x * x.z);
      d += DMat3::from_cols(y * x.x, y * x.y, y * x.z);
    }
    let size = (c.x_axis.x + c.y_axis.y + c.z_axis.z) / 3.0;
    if c.determinant() <= 1e-9 * size.powi(3) {
      return None; // flat, or a line: more than one matrix would do
    }
    let a = d * c.inverse();
    // translate, rotate and scale only: the columns of rotate * scale are at right angles to each other
    let cols = [a.x_axis, a.y_axis, a.z_axis];
    for (i, j) in [(0, 1), (0, 2), (1, 2)] {
      if cols[i].dot(cols[j]).abs() > 1e-4 * cols[i].length() * cols[j].length() {
        return None;
      }
    }
    let t = qm - a * pm;
    let m = [cols[0].x, cols[1].x, cols[2].x, t.x, cols[0].y, cols[1].y, cols[2].y, t.y, cols[0].z, cols[1].z, cols[2].z, t.z];
    let m = m.map(|v| v as f32);
    self.fits(&m, k).then_some(Some(m))
  }

  // changed rows k as pieces one matrix (or nothing) explains, halving a piece where none does. rows
  // left out of every piece go as bytes
  fn cover(&self, k: Range<usize>, out: &mut Vec<(Range<usize>, Option<Matrix>)>) {
    match self.fit(&k) {
      Some(m) => out.push((k, m)),
      None if k.len() >= 2 * MIN_ROWS => {
        let mid = k.start + k.len() / 2;
        self.cover(k.start..mid, out);
        self.cover(mid..k.end, out);
      }
      None => {}
    }
  }
}

// ---- diff and apply ----

// where new differs from old outside skip, as (offset, new bytes). runs less than GAP apart join up
fn splices(old: &[u8], new: &[u8], skip: &[Range<usize>]) -> Vec<(u32, Vec<u8>)> {
  let differs = |i: usize| old[i] != new[i] && !skip.iter().any(|r| r.contains(&i));
  let mut out = Vec::new();
  let mut i = 0;
  while i < new.len() {
    if !differs(i) {
      i += 1;
      continue;
    }
    let (start, mut end) = (i, i + 1);
    let mut j = end;
    while j < new.len() && j < end + GAP {
      if differs(j) {
        end = j + 1;
      }
      j += 1;
    }
    out.push((start as u32, new[start..end].to_vec()));
    i = end;
  }
  out
}

// an old part made into the new one, the same length: mesh rows moved, then the bytes that still differ
fn edit(old: &[u8], new: &[u8], shape: bool) -> (Vec<Move>, Vec<(u32, Vec<u8>)>) {
  let mut mid = old.to_vec();
  let mut moves = Vec::new();
  let mut skip = Vec::new(); // rows a matrix (or nothing) explains: kept out of the splices
  let layout = if shape { (mesh_rows(old), mesh_rows(new)) } else { (None, None) };
  if let (Some((vertices, count, normals)), Some(other)) = layout {
    if other == (vertices, count, normals) {
      let read_normals = |bytes: &[u8]| normals.map_or(Vec::new(), |at| read_rows(bytes, at, count));
      let (p, q) = (read_rows(old, vertices, count), read_rows(new, vertices, count));
      let size = q.iter().fold(1.0f32, |s, v| s.max(v.abs().max_element()));
      let rows = Rows { p, q, pn: read_normals(old), qn: read_normals(new), tol: POINT_TOL * size };

      // runs of rows whose bytes changed
      let differs = |at: usize, k: usize| old[at + 12 * k..at + 12 * k + 12] != new[at + 12 * k..at + 12 * k + 12];
      let changed = |k: usize| differs(vertices, k) || normals.is_some_and(|at| differs(at, k));
      let mut covered = Vec::new();
      let mut k = 0;
      while k < count {
        let start = k;
        while k < count && changed(k) {
          k += 1;
        }
        if k > start {
          rows.cover(start..k, &mut covered);
        }
        k += 1;
      }

      // pieces next to each other that one matrix explains become one
      let mut pieces: Vec<(Range<usize>, Option<Matrix>)> = Vec::new();
      for (k, m) in covered {
        if let Some((last, lm)) = pieces.last_mut() {
          let joins = last.end == k.start && match (lm.as_ref(), m.as_ref()) {
            (None, None) => true,
            (Some(a), Some(_)) => rows.fits(a, &k),
            _ => false,
          };
          if joins {
            last.end = k.end;
            continue;
          }
        }
        pieces.push((k, m));
      }

      for (k, m) in pieces {
        skip.push(vertices + 12 * k.start..vertices + 12 * k.end);
        if let Some(at) = normals {
          skip.push(at + 12 * k.start..at + 12 * k.end);
        }
        if let Some(m) = m {
          let mv = Move { first: k.start as u32, count: k.len() as u32, m };
          move_rows(&mut mid, &mv).expect("the same mesh layout as the old part");
          moves.push(mv);
        }
      }
    }
  }
  let splices = splices(&mid, new, &skip);
  (moves, splices)
}

// what diff found: the patch, the scene it makes, and how many matrices are in it
pub struct Delta {
  pub patch: Vec<u8>,
  pub scene: Vec<u8>, // apply(base, patch): new, except that moved rows are where their matrix puts them
  pub moves: usize,
}

// a patch that makes new out of base, if it comes out under half of new's size
pub fn diff(base: &[u8], new: &[u8]) -> Option<Delta> {
  let (old_parts, new_parts) = (parts(base).ok()?, parts(new).ok()?);
  let old_part = |i: usize| &base[old_parts[i].clone()];
  // the same bytes anywhere in the old scene, the first of equal ones
  let mut same: HashMap<&[u8], u32> = HashMap::new();
  for i in (0..old_parts.len()).rev() {
    same.insert(old_part(i), i as u32);
  }
  let (old_last, new_last) = (old_parts.len() - 1, new_parts.len() - 1);
  let (mut pieces, mut moves) = (Vec::new(), 0);
  for (j, range) in new_parts.iter().enumerate() {
    let part = &new[range.clone()];
    if let Some(&i) = same.get(part) {
      pieces.push(Piece::Same(i));
      continue;
    }
    // or the old part in the same place: the header, the lights, or the shape with the same number
    let shape = j != 0 && j != new_last;
    let i = match j {
      0 => Some(0),
      j if j == new_last => Some(old_last),
      j if j < old_last => Some(j),
      _ => None,
    };
    match i {
      Some(i) if old_part(i).len() == part.len() && (!shape || old_part(i)[0] == part[0]) => {
        let (m, splices) = edit(old_part(i), part, shape);
        moves += m.len();
        pieces.push(Piece::Changed { part: i as u32, moves: m, splices });
      }
      _ => pieces.push(Piece::New(part.to_vec())),
    }
  }
  let scene = build(base, &old_parts, &pieces).ok()?;
  let patch = Patch { base: fnv(base), result: fnv(&scene), pieces }.encode();
  (patch.len() * 2 < new.len()).then_some(Delta { patch, scene, moves })
}

// the pieces put together, old parts taken from base
fn build(base: &[u8], parts: &[Range<usize>], pieces: &[Piece]) -> WireResult<Vec<u8>> {
  let old = |i: u32| parts.get(i as usize).map(|r| &base[r.clone()]).ok_or(format!("no part {i} in the scene"));
  let mut scene = Vec::with_capacity(base.len());
  for piece in pieces {
    match piece {
      Piece::Same(i) => scene.extend_from_slice(old(*i)?),
      Piece::Changed { part, moves, splices } => {
        let mut bytes = old(*part)?.to_vec();
        if !moves.is_empty() && (*part == 0 || *part as usize + 1 == parts.len()) {
          return Err(format!("a move for part {part}, which isn't a shape"));
        }
        for mv in moves {
          move_rows(&mut bytes, mv)?;
        }
        for (at, new) in splices {
          let (at, end) = (*at as usize, *at as usize + new.len());
          if end > bytes.len() {
            return Err(format!("a splice past the end of part {part}"));
          }
          bytes[at..end].copy_from_slice(new);
        }
        scene.extend(bytes);
      }
      Piece::New(bytes) => scene.extend_from_slice(bytes),
    }
  }
  Ok(scene)
}

// the scene a patch makes of base. checked at both ends: the patch has to be for these bytes, and what it
// makes has to be what the client made, so every server renders the same scene
pub fn apply(base: &[u8], patch: &[u8]) -> WireResult<Vec<u8>> {
  let patch = Patch::decode(patch)?;
  if fnv(base) != patch.base {
    return Err("the patch is for another scene".to_string());
  }
  let scene = build(base, &parts(base)?, &patch.pieces)?;
  if fnv(&scene) != patch.result {
    return Err("the patched scene came out different from the client's".to_string());
  }
  Ok(scene)
}

// the checksums a patch starts with: (the scene it's for, the scene it makes)
pub fn sums(patch: &[u8]) -> WireResult<(u64, u64)> {
  let mut r = Reader::new(patch);
  Ok((r.u64()?, r.u64()?))
}

// fnv-1a, 64 bits, the hub's checksum (hub.rs): the same on every machine
pub fn fnv(bytes: &[u8]) -> u64 {
  let mut sum: u64 = 0xcbf2_9ce4_8422_2325;
  for &b in bytes {
    sum = (sum ^ b as u64).wrapping_mul(0x0100_0000_01b3);
  }
  sum
}

// ---- the temp folder ----

// the scenes the farm sent whole and the patches it made, by scene id, in the temp folder. a later run
// makes patches against those scenes too, and a hub relay finds the patch there for a render server
// that has its base from an earlier run
pub struct Store {
  dir: PathBuf,
}

impl Store {
  pub fn open() -> Store {
    // the tests get their own folder
    let name = if cfg!(test) { format!("raytracer-scenes-test-{}", std::process::id()) } else { "raytracer-scenes".to_string() };
    Store::at(std::env::temp_dir().join(name))
  }

  pub fn at(dir: PathBuf) -> Store {
    let _ = fs::create_dir_all(&dir);
    Store { dir }
  }

  fn path(&self, kind: &str, id: u64) -> PathBuf {
    self.dir.join(format!("{kind}-{id:016x}.bin"))
  }

  pub fn put_scene(&self, id: u64, scene: &[u8]) {
    self.put("scene", id, scene, KEEP_SCENES);
  }

  pub fn put_patch(&self, id: u64, patch: &[u8]) {
    self.put("patch", id, patch, KEEP_PATCHES);
  }

  // the patch that makes scene id
  pub fn patch(&self, id: u64) -> Option<Vec<u8>> {
    fs::read(self.path("patch", id)).ok()
  }

  // the whole scenes, newest first
  pub fn scenes(&self) -> Vec<(u64, Vec<u8>)> {
    self.list("scene").into_iter().filter_map(|(id, path)| Some((id, fs::read(path).ok()?))).collect()
  }

  // a copy renamed over, so nobody reads half a file. written again if it's there, so it counts as new.
  // the oldest past keep go
  fn put(&self, kind: &str, id: u64, bytes: &[u8], keep: usize) {
    let path = self.path(kind, id);
    let tmp = path.with_extension("tmp");
    if fs::write(&tmp, bytes).is_ok() {
      let _ = fs::rename(&tmp, &path);
    }
    for (_, old) in self.list(kind).into_iter().skip(keep) {
      let _ = fs::remove_file(old);
    }
  }

  // (id, path) of every file of a kind, newest first
  fn list(&self, kind: &str) -> Vec<(u64, PathBuf)> {
    let Ok(entries) = fs::read_dir(&self.dir) else { return Vec::new() };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = entries.flatten().filter_map(|entry| {
      let name = entry.file_name().into_string().ok()?;
      let id = u64::from_str_radix(name.strip_prefix(kind)?.strip_prefix('-')?.strip_suffix(".bin")?, 16).ok()?;
      Some((entry.metadata().ok()?.modified().ok()?, id, entry.path()))
    }).collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    files.into_iter().map(|(_, id, path)| (id, path)).collect()
  }
}

// the whole scenes the farm makes patches against: the ones it sent lately, and the store's
pub struct Bases {
  recent: VecDeque<(u64, Arc<Vec<u8>>)>, // newest last
  store: Store,
  looked: bool, // the store's scenes are in recent
}

impl Bases {
  pub fn new() -> Bases {
    Bases { recent: VecDeque::new(), store: Store::open(), looked: false }
  }

  // the smallest patch for scene, and the id of the scene it's against. none for a scene that is one of
  // them, or when no patch comes out small enough
  pub fn diff(&mut self, scene: &[u8]) -> Option<(u64, Delta)> {
    if !self.looked {
      self.looked = true;
      for (id, bytes) in self.store.scenes().into_iter().take(KEEP_SCENES) {
        if !self.recent.iter().any(|(s, _)| *s == id) {
          self.recent.push_front((id, Arc::new(bytes)));
        }
      }
    }
    if self.recent.iter().any(|(_, base)| base[..] == *scene) {
      return None;
    }
    // newest first, so of two patches the same size the newer base's wins
    self.recent.iter().rev().filter_map(|(id, base)| Some((*id, diff(base, scene)?))).min_by_key(|(_, d)| d.patch.len())
  }

  // a scene that went out whole: a base from now on, and in the store for the next run
  pub fn add(&mut self, id: u64, scene: Arc<Vec<u8>>) {
    self.store.put_scene(id, &scene);
    self.recent.retain(|(s, _)| *s != id);
    self.recent.push_back((id, scene));
    if self.recent.len() > KEEP_SCENES {
      self.recent.pop_front();
    }
  }

  // a patch the farm made, for the hub relays to find
  pub fn add_patch(&self, id: u64, patch: &[u8]) {
    self.store.put_patch(id, patch);
  }
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;
  use std::time::Duration;
  use crate::raytracer::obj::parse_obj;
  use crate::raytracer::scene::Scene;
  use crate::scenes;

  /// A fixed material for the test meshes; it is the same before and after every change.
  fn vase_material() -> Material {
    Material { k_d: Vec3::new(0.05, 0.5, 0.55), k_s: Vec3::splat(0.65), p: 80.0 }
  }

  /// Writes an .obj the way Blender exports it again after the object was transformed by `a` (rotate and scale)
  /// and then moved by `t`: positions with 6 decimals, normals through the inverse transpose with 4.
  fn moved_obj(text: &str, a: DMat3, t: DVec3) -> String {
    let turn = a.inverse().transpose();
    let lines = text.lines().map(|line| {
      let mut words = line.split_whitespace();
      let kind = words.next();
      let v: Vec<f64> = words.filter_map(|s| s.parse().ok()).collect();
      match kind {
        Some("v") => {
          let p = a * DVec3::new(v[0], v[1], v[2]) + t;
          format!("v {:.6} {:.6} {:.6}", p.x, p.y, p.z)
        }
        Some("vn") => {
          let n = (turn * DVec3::new(v[0], v[1], v[2])).normalize();
          format!("vn {:.4} {:.4} {:.4}", n.x, n.y, n.z)
        }
        _ => line.to_string(),
      }
    });
    lines.collect::<Vec<_>>().join("\n")
  }

  /// Joins two .obj files into one, the way Blender exports a whole scene: the second file's vertex and normal
  /// indices continue after the first file's.
  fn one_obj(first: &str, second: &str) -> String {
    let count = |kind: &str| first.lines().filter(|l| l.split_whitespace().next() == Some(kind)).count();
    let (v, vn) = (count("v"), count("vn"));
    let shift = |corner: &str| {
      let mut parts: Vec<String> = corner.split('/').map(String::from).collect();
      parts[0] = (parts[0].parse::<usize>().unwrap() + v).to_string();
      if let Some(n) = parts.get_mut(2).filter(|n| !n.is_empty()) {
        *n = (n.parse::<usize>().unwrap() + vn).to_string();
      }
      parts.join("/")
    };
    let second = second.lines().map(|line| match line.strip_prefix("f ") {
      Some(corners) => format!("f {}", corners.split_whitespace().map(shift).collect::<Vec<_>>().join(" ")),
      None => line.to_string(),
    });
    format!("{first}\n{}", second.collect::<Vec<_>>().join("\n"))
  }

  /// An encoded scene whose only shape is the mesh in `text`, with one point light.
  fn scene_with(text: &str) -> Vec<u8> {
    let mut scene = Scene::new();
    scene.add(parse_obj(text, vase_material()));
    scene.add_light(Light { pos: Vec3::new(0.0, 9.0, 3.0), i: Vec3::splat(0.5) });
    scene.encode()
  }

  /// The largest per-coordinate distance between matching vertices of the first shape, a mesh, in two encoded
  /// scenes.
  fn mesh_gap(a: &[u8], b: &[u8]) -> f32 {
    let (ma, mb) = (&a[parts(a).unwrap()[1].clone()], &b[parts(b).unwrap()[1].clone()]);
    let ((va, count, _), (vb, _, _)) = (mesh_rows(ma).unwrap(), mesh_rows(mb).unwrap());
    let (pa, pb) = (read_rows(ma, va, count), read_rows(mb, vb, count));
    pa.iter().zip(pb).map(|(x, y)| (*x - y).abs().max_element()).fold(0.0, f32::max)
  }

  /// The vase from `models/vase.obj`, as exported from Blender.
  fn vase() -> String {
    fs::read_to_string("models/vase.obj").unwrap()
  }

  /// An encoded scene splits into parts that follow each other and cover every byte: a 16-byte header, one part
  /// per shape, and one for the lights.
  #[test]
  fn parts_are_the_header_each_shape_and_the_lights() {
    let scene = scenes::table().scene.encode();
    let parts = parts(&scene).unwrap();
    assert_eq!(parts.len(), 1 + 3 + 1); // The header, the vase, table and backdrop, then the lights.
    assert_eq!(parts[0], 0..16); // The background color and the shape count.
    assert!(parts.windows(2).all(|pair| pair[0].end == pair[1].start));
    assert_eq!(parts.last().unwrap().end, scene.len());
  }

  /// Moving one sphere, as dragging it in the preview does, gives a patch under 100 bytes even though the scene
  /// carries the Earth texture, and applying the patch rebuilds the new scene byte for byte.
  #[test]
  fn moving_a_shape_the_way_the_preview_does_is_a_few_bytes() {
    let mut job = scenes::everything();
    let before = job.scene.encode();
    let earth = job.scene.shape_mut(1);
    let at = earth.transform().translate();
    earth.transform_mut().set_translate(at + Vec3::new(0.5, 0.0, -0.25));
    let after = job.scene.encode();

    let delta = diff(&before, &after).unwrap();
    assert!(delta.patch.len() < 100, "{} bytes for a {} byte scene", delta.patch.len(), after.len()); // The scene holds the Earth texture, about 1.5 MB.
    assert_eq!(delta.moves, 0);
    assert!(delta.scene == after); // Byte for byte.
    assert!(apply(&before, &delta.patch).unwrap() == after);
  }

  /// When Blender exports the vase again after it was rotated, scaled and moved, the patch describes the change
  /// as one 3 x 4 matrix instead of new vertex bytes: under 200 bytes, and matching the exported vertices to
  /// within the .obj's rounding. A pure translate is found as one matrix too.
  #[test]
  fn a_mesh_exported_again_after_it_moved_is_one_matrix() {
    // Turned 30 degrees about y, stretched 1.5 times along y, scaled by 1.25 and moved, as Blender exports it.
    let a = DMat3::from_rotation_y(30f64.to_radians()) * DMat3::from_diagonal(DVec3::new(1.25, 1.875, 1.25));
    let before = scene_with(&vase());
    let after = scene_with(&moved_obj(&vase(), a, DVec3::new(0.5, 0.25, -1.5)));

    let delta = diff(&before, &after).unwrap();
    assert_eq!(delta.moves, 1);
    assert!(delta.patch.len() < 200, "{} bytes for a {} byte scene", delta.patch.len(), after.len());
    assert!(mesh_gap(&delta.scene, &after) < 1e-4); // Within the .obj's 6 decimals and f32 precision.
    assert!(apply(&before, &delta.patch).unwrap() == delta.scene);
    assert!(Scene::decode(&delta.scene).is_ok());

    // Moved only, a translate, so the normals stay exactly as they were.
    let after = scene_with(&moved_obj(&vase(), DMat3::IDENTITY, DVec3::new(0.0, 0.0, 0.5)));
    let delta = diff(&before, &after).unwrap();
    assert_eq!(delta.moves, 1);
    assert!(mesh_gap(&delta.scene, &after) < 1e-4);
  }

  /// When two objects exported as one mesh move differently (the vase back, the table turned and slid over),
  /// each gets a matrix of its own, and the patch stays under 2 KB.
  #[test]
  fn two_objects_in_one_mesh_get_a_matrix_each() {
    let table = fs::read_to_string("models/table.obj").unwrap();
    let before = scene_with(&one_obj(&vase(), &table));
    // The vase moved back; the table turned 15 degrees and moved over.
    let vase = moved_obj(&vase(), DMat3::IDENTITY, DVec3::new(0.0, 0.0, 0.5));
    let table = moved_obj(&table, DMat3::from_rotation_y(15f64.to_radians()), DVec3::new(0.25, 0.0, 0.0));
    let after = scene_with(&one_obj(&vase, &table));

    let delta = diff(&before, &after).unwrap();
    assert!(delta.moves >= 2, "{} matrices", delta.moves);
    assert!(delta.patch.len() < 2048, "{} bytes for a {} byte scene", delta.patch.len(), after.len());
    assert!(mesh_gap(&delta.scene, &after) < 1e-4);
  }

  /// Three vertices pulled up can't be explained by any matrix, so the patch carries just those changed bytes,
  /// under 1 KB, and rebuilds the new scene exactly.
  #[test]
  fn a_bent_mesh_goes_as_its_changed_bytes() {
    // Three vertices pulled up: no matrix explains that.
    let bent: Vec<String> = vase().lines().enumerate().map(|(k, line)| match (k, line.strip_prefix("v ")) {
      (10 | 11 | 500, Some(p)) => {
        let p: Vec<f64> = p.split_whitespace().map(|s| s.parse().unwrap()).collect();
        format!("v {:.6} {:.6} {:.6}", p[0], p[1] + 0.1, p[2])
      }
      _ => line.to_string(),
    }).collect();
    let before = scene_with(&vase());
    let after = scene_with(&bent.join("\n"));

    let delta = diff(&before, &after).unwrap();
    assert_eq!(delta.moves, 0);
    assert!(delta.scene == after);
    assert!(delta.patch.len() < 1024, "{} bytes", delta.patch.len());
  }

  /// A shear isn't a translate, rotate or scale, so nearly every vertex would have to go as bytes. That is more
  /// than half the scene, so `diff` offers no patch and the whole scene is sent instead.
  #[test]
  fn a_shear_is_not_a_move() {
    // x + 0.5 y: not a translate, rotate or scale.
    let shear = DMat3::from_cols(DVec3::X, DVec3::new(0.5, 1.0, 0.0), DVec3::Z);
    let before = scene_with(&vase());
    let after = scene_with(&moved_obj(&vase(), shear, DVec3::ZERO));
    assert!(diff(&before, &after).is_none());
  }

  /// Two unrelated scenes, spheres against meshes, share too little for a patch to pay off, so `diff` returns
  /// none.
  #[test]
  fn unrelated_scenes_get_no_patch() {
    let spheres = scenes::soft_shadows().scene.encode();
    let meshes = scenes::table().scene.encode();
    assert!(diff(&spheres, &meshes).is_none());
  }

  /// `apply` rejects a patch used on a scene it wasn't made for, a cut-off patch, and a patch with any single
  /// bit flipped, always with an error, never with a panic or a wrong scene.
  #[test]
  fn apply_turns_away_any_broken_patch() {
    let mut job = scenes::soft_shadows();
    let before = job.scene.encode();
    job.scene.shape_mut(2).transform_mut().set_translate(Vec3::new(-1.5, 0.5, 0.0));
    let after = job.scene.encode();
    let patch = diff(&before, &after).unwrap().patch;
    assert!(apply(&before, &patch).unwrap() == after);

    assert!(apply(&after, &patch).is_err()); // A patch for another scene.
    assert!(apply(&before, &patch[..patch.len() - 1]).is_err());
    // Every single changed byte is caught, by the checksums or as a malformed patch, never as a panic.
    for k in 0..patch.len() {
      let mut broken = patch.clone();
      broken[k] ^= 1;
      assert!(apply(&before, &broken).is_err(), "byte {k}");
    }
  }

  /// The temp-folder store keeps only the newest 8 scenes and finds patches by scene id. `Bases` then picks,
  /// among the scenes sent whole, the one that gives the smallest patch, and offers no patch for a scene that
  /// is itself a base.
  #[test]
  fn the_store_keeps_the_newest_and_bases_pick_the_smallest_patch() {
    let dir = std::env::temp_dir().join(format!("raytracer-store-test-{}", std::process::id()));
    let store = Store::at(dir.clone());
    for id in 0..10u64 {
      store.put_scene(id, &[id as u8; 4]);
      std::thread::sleep(Duration::from_millis(5)); // So each one is newer than the last.
    }
    let kept: Vec<u64> = store.scenes().iter().map(|(id, _)| *id).collect();
    assert_eq!(kept, (2..10).rev().collect::<Vec<_>>());
    store.put_patch(7, b"patch");
    assert_eq!(store.patch(7).as_deref(), Some(&b"patch"[..]));
    assert_eq!(store.patch(8), None);
    fs::remove_dir_all(&dir).ok();

    // b is one moved sphere away from c and a is two, so the patch should be against b.
    let mut job = scenes::soft_shadows();
    let a = job.scene.encode();
    job.scene.shape_mut(1).transform_mut().set_translate(Vec3::new(-4.5, 1.0, 0.0));
    let b = job.scene.encode();
    job.scene.shape_mut(2).transform_mut().set_translate(Vec3::new(-1.5, 1.0, 0.0));
    let c = job.scene.encode();
    let dir = std::env::temp_dir().join(format!("raytracer-bases-test-{}", std::process::id()));
    let mut bases = Bases { recent: VecDeque::new(), store: Store::at(dir.clone()), looked: true };
    bases.add(1, Arc::new(a));
    bases.add(2, Arc::new(b.clone()));
    let (base, delta) = bases.diff(&c).unwrap();
    assert_eq!(base, 2);
    assert!(delta.scene == c);
    assert!(bases.diff(&b).is_none()); // b is a base itself, so there's nothing to patch.
    fs::remove_dir_all(&dir).ok();
  }
}
