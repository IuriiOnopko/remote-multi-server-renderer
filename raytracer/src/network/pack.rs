use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;

use crate::network::wire::WireResult;

// a task's resolved pixels, made smaller for the trip back to the client. a task is a slice of the
// shuffled pixel order, so pixels next to each other in it are far apart on screen and look like noise
// to a compressor. sorted by where they are on screen, neighbors line up again and deflate (what png
// uses) gets them 2 to 8 times smaller. both ends know the task's pixels, so the sorted order isn't sent

// rgb (3 bytes a pixel, in the order of `pixels`) -> sorted by pixel index, then deflated
pub fn pack(pixels: &[u32], rgb: &[u8]) -> Vec<u8> {
  let mut sorted = Vec::with_capacity(rgb.len());
  for k in by_position(pixels) {
    sorted.extend_from_slice(&rgb[3 * k..3 * k + 3]);
  }
  let mut out = ZlibEncoder::new(Vec::new(), Compression::default());
  out.write_all(&sorted).unwrap(); // into memory, can't fail
  out.finish().unwrap()
}

// the other way: 3 bytes a pixel again, back in the order of `pixels`
pub fn unpack(pixels: &[u32], packed: &[u8]) -> WireResult<Vec<u8>> {
  let size = pixels.len() * 3;
  let mut sorted = Vec::with_capacity(size);
  // one byte past the size is enough to tell it's wrong, so a bad message can't inflate into gigabytes
  ZlibDecoder::new(packed).take(size as u64 + 1).read_to_end(&mut sorted).map_err(|e| format!("pixels don't unpack: {e}"))?;
  if sorted.len() != size {
    return Err(format!("{} bytes of pixels for {} pixels", sorted.len(), pixels.len()));
  }
  let mut rgb = vec![0u8; size];
  for (s, k) in by_position(pixels).into_iter().enumerate() {
    rgb[3 * k..3 * k + 3].copy_from_slice(&sorted[3 * s..3 * s + 3]);
  }
  Ok(rgb)
}

// where each of the task's pixels goes in screen order (x + y * width, from the bottom row up).
// a task never has a pixel twice, so both ends sort it the same way
fn by_position(pixels: &[u32]) -> Vec<usize> {
  let mut ks: Vec<usize> = (0..pixels.len()).collect();
  ks.sort_unstable_by_key(|&k| pixels[k]);
  ks
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;
  use crate::raytracer::sampler::pixel_order;
  use crate::raytracer::trace::render_pixels;
  use crate::scenes;

  /// Packing sorts a task's pixels by position before deflating them. Unpacking with the same slice of the
  /// order must put every pixel back in the task's own order.
  #[test]
  fn pixels_come_back_in_the_tasks_order() {
    let order = pixel_order(5000, 3);
    let task = &order[1000..1700];
    let rgb: Vec<u8> = (0..task.len() * 3).map(|b| (b * 7 % 251) as u8).collect();
    assert_eq!(unpack(task, &pack(task, &rgb)).unwrap(), rgb);
  }

  /// A real rendered task, 2,000 pixels of the benchmark scene, must pack to under two thirds of its raw size
  /// and unpack unchanged.
  #[test]
  fn a_rendered_task_packs_smaller_than_it_was() {
    let job = scenes::benchmark();
    let order = pixel_order(job.width * job.height, 9);
    let task = &order[..2000];
    let rgb = render_pixels(&job.scene, &job.camera, job.width, job.height, job.n, task, 2);
    let packed = pack(task, &rgb);
    // A small, noisy image, so it shrinks less than a full-size render does.
    assert!(packed.len() * 3 < rgb.len() * 2, "{} -> {} bytes", rgb.len(), packed.len());
    assert_eq!(unpack(task, &packed).unwrap(), rgb);
  }

  /// Unpacking fails with an error instead of returning wrong pixels when the bytes aren't a packed task, when
  /// the task has more or fewer pixels than were packed, or when one bit of the data is flipped.
  #[test]
  fn broken_or_wrong_sized_pixels_are_errors() {
    let task = [4, 1, 3];
    let packed = pack(&task, &[1, 2, 3, 4, 5, 6, 7, 8, 9]);
    assert!(unpack(&task, b"not pixels").is_err());
    assert!(unpack(&task[..2], &packed).is_err()); // The data holds more pixels than this task has...
    assert!(unpack(&[4, 1, 3, 7], &packed).is_err()); // ...and here fewer.
    let mut broken = packed.clone();
    *broken.last_mut().unwrap() ^= 1; // Flips a bit of zlib's checksum at the end.
    assert!(unpack(&task, &broken).is_err());
  }
}
