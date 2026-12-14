use std::f32::consts::FRAC_PI_4;

use glam::Vec2;

// random numbers for the samples (M&S 13.4). seeded from the pixel, so a pixel comes out the same
// on every run and on every server: "a hash of the integer coordinates, so it is repeatable"
// (lecture 14 slide 39)
pub struct Rng {
  state: u64,
}

impl Rng {
  pub fn new(seed: u64) -> Self {
    Self { state: splitmix(seed) | 1 } // xorshift gets stuck on 0
  }

  // xorshift64* (Marsaglia's xorshift, scrambled by Vigna)
  pub fn next_u32(&mut self) -> u32 {
    let mut x = self.state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    self.state = x;
    (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32
  }

  // uniform in [0, 1), 24 bits so it never rounds up to 1
  pub fn float(&mut self) -> f32 {
    (self.next_u32() >> 8) as f32 / (1u32 << 24) as f32
  }

  // uniform in 0..n
  pub fn below(&mut self, n: u32) -> u32 {
    ((self.next_u32() as u64 * n as u64) >> 32) as u32
  }
}

// mixes up a seed, so neighboring pixels (seeds 1 apart) don't start out alike (splitmix64)
fn splitmix(seed: u64) -> u64 {
  let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
  z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
  z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
  z ^ (z >> 31)
}

// one seed per pixel, x in the high half and y in the low half
pub fn pixel_seed(x: u32, y: u32) -> u64 {
  ((x as u64) << 32) | y as u64
}

// M&S 13.4.1, n x n jittered samples: one random point in every cell of an n x n grid on the unit square
pub fn jittered(n: u32, rng: &mut Rng) -> Vec<Vec2> {
  let mut points = Vec::with_capacity((n * n) as usize);
  for p in 0..n {
    for q in 0..n {
      points.push(Vec2::new((p as f32 + rng.float()) / n as f32, (q as f32 + rng.float()) / n as f32));
    }
  }
  points
}

// M&S 13.4.2 "shuffle the points in array s[]", Fisher-Yates
pub fn shuffle<T>(items: &mut [T], rng: &mut Rng) {
  for i in (1..items.len()).rev() {
    let j = rng.below(i as u32 + 1) as usize;
    items.swap(i, j);
  }
}

// unit square -> unit disk for a round lens. concentric map (Shirley & Chiu 1997): neighboring
// cells stay neighbors, and the center of the square goes to the center of the disk
pub fn to_disk(s: Vec2) -> Vec2 {
  let a = 2.0 * s.x - 1.0; // -1..1
  let b = 2.0 * s.y - 1.0;
  if a == 0.0 && b == 0.0 {
    return Vec2::ZERO;
  }
  let (r, phi) = if a.abs() > b.abs() {
    (a, FRAC_PI_4 * (b / a))
  } else {
    (b, 2.0 * FRAC_PI_4 - FRAC_PI_4 * (a / b))
  };
  Vec2::new(r * phi.cos(), r * phi.sin())
}

// every pixel index once, in random order (the proposal's random pixel selection). same seed -> same
// order, so the client and the servers can both build it and a task only has to say where it starts
pub fn pixel_order(count: u32, seed: u64) -> Vec<u32> {
  let mut order: Vec<u32> = (0..count).collect();
  shuffle(&mut order, &mut Rng::new(seed));
  order
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;

  /// The generator is fully determined by its seed, which is what lets every machine draw the same random
  /// samples for a pixel, while neighboring seeds give unrelated numbers.
  #[test]
  fn same_seed_gives_the_same_numbers() {
    let mut a = Rng::new(42);
    let mut b = Rng::new(42);
    for _ in 0..100 {
      assert_eq!(a.next_u32(), b.next_u32());
    }
    // A neighboring seed starts somewhere else entirely.
    assert_ne!(Rng::new(42).next_u32(), Rng::new(43).next_u32());
  }

  /// `float` always lies in [0, 1) and spreads evenly: 10,000 draws put within 15 percent of 1,000 into each
  /// tenth of the range.
  #[test]
  fn float_stays_in_zero_to_one_and_spreads_out() {
    let mut rng = Rng::new(7);
    let mut buckets = [0; 10];
    for _ in 0..10_000 {
      let f = rng.float();
      assert!((0.0..1.0).contains(&f), "{f}");
      buckets[(f * 10.0) as usize] += 1;
    }
    // About 1,000 in each tenth.
    assert!(buckets.iter().all(|&b| (850..1150).contains(&b)), "{buckets:?}");
  }

  /// `below(n)` always returns a number under `n`, for every n from 1 to 49.
  #[test]
  fn below_never_reaches_n() {
    let mut rng = Rng::new(3);
    for n in 1..50 {
      for _ in 0..50 {
        assert!(rng.below(n) < n);
      }
    }
  }

  /// Jittered sampling with n = 4 gives 16 points, exactly one in each cell of the 4 x 4 grid over the unit
  /// square (M&S 13.4.1).
  #[test]
  fn jittered_puts_one_point_in_every_cell() {
    let n = 4;
    let points = jittered(n, &mut Rng::new(1));
    assert_eq!(points.len(), 16);
    let mut seen = [false; 16];
    for p in &points {
      let cell = (p.x * n as f32) as usize * n as usize + (p.y * n as f32) as usize;
      assert!(!seen[cell], "two points in cell {cell}");
      seen[cell] = true;
    }
  }

  /// `shuffle` changes the order without losing or repeating an item.
  #[test]
  fn shuffle_keeps_every_item() {
    let mut items: Vec<u32> = (0..100).collect();
    shuffle(&mut items, &mut Rng::new(9));
    assert_ne!(items, (0..100).collect::<Vec<u32>>()); // The order changed...
    items.sort();
    assert_eq!(items, (0..100).collect::<Vec<u32>>()); // ...but nothing was lost or doubled.
  }

  /// `to_disk` turns a lens sample in the unit square into a point on the unit disk: the center stays the
  /// center, every point lands inside the circle, and the middle of an edge lands on the circle itself.
  #[test]
  fn to_disk_keeps_the_center_and_stays_inside_the_unit_circle() {
    assert_eq!(to_disk(Vec2::splat(0.5)), Vec2::ZERO);
    let mut rng = Rng::new(5);
    for _ in 0..1000 {
      let d = to_disk(Vec2::new(rng.float(), rng.float()));
      assert!(d.length() <= 1.0 + 1e-5, "{d}");
    }
    // The middle of an edge of the square lands on the circle.
    assert!((to_disk(Vec2::new(1.0, 0.5)).length() - 1.0).abs() < 1e-5);
  }

  /// The pixel order is a shuffle of every pixel index that depends only on the seed, so the client and every
  /// server build the same order without it ever being sent.
  #[test]
  fn pixel_order_is_a_repeatable_shuffle_of_every_pixel() {
    let order = pixel_order(1000, 11);
    assert_eq!(order, pixel_order(1000, 11));
    assert_ne!(order, pixel_order(1000, 12));
    let mut sorted = order.clone();
    sorted.sort();
    assert_eq!(sorted, (0..1000).collect::<Vec<u32>>());
  }
}
