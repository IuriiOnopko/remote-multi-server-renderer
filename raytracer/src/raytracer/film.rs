pub struct Film {
  width: u32,
  height: u32,
  pixels: Vec<(u8, u8, u8)>,
}

impl Film {
  pub fn new(width: u32, height: u32) -> Self {
    let pixel_count = width*height; 
    let pixels = vec![(0, 0, 0); pixel_count as usize];

    Self{width, height, pixels}
  }

  // note: I will consider x,y as s,t - meaning x = 0, y = 0 is at bottom left
  pub fn set_pixel(&mut self, x: u32, y: u32, c: (u8, u8, u8)) {
    if x >= self.width || y >= self.height {
      eprintln!("Invalid value for x or y");
    } else {
      let array_pos = x + (self.height - 1 - y) * self.width;
      self.pixels[array_pos as usize] = c;
    }
  }

  pub fn aspect(&self) -> f32 {
    self.width as f32 / self.height as f32
  }

  pub fn save(&self, path: &str) -> image::ImageResult<()> {
    // Flatten (u8, u8, u8) pixels into the flat RGB byte buffer
    // save_buffer expects: [r0, g0, b0, r1, g1, b1, ...].
    let mut buffer = Vec::with_capacity(self.pixels.len() * 3);
    for &(r, g, b) in &self.pixels {
      buffer.push(r);
      buffer.push(g);
      buffer.push(b);
    }

    image::save_buffer(path, &buffer, self.width, self.height, image::ColorType::Rgb8)
  }
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;
  use std::env;
  use std::fs;
  use std::path::PathBuf;

  // Deletes the file it wraps when dropped, so a saved test PNG doesn't
  // linger even if an assertion panics partway through a test.
  struct TempPngPath(PathBuf);

  impl TempPngPath {
    fn new(name: &str) -> Self {
      Self(env::temp_dir().join(name))
    }

    fn as_str(&self) -> &str {
      self.0.to_str().unwrap()
    }
  }

  impl Drop for TempPngPath {
    fn drop(&mut self) {
      let _ = fs::remove_file(&self.0);
    }
  }

  #[test]
  fn new_fills_buffer_with_black_and_correct_size() {
    let film = Film::new(4, 3);
    assert_eq!(film.pixels.len(), 12);
    for &pixel in &film.pixels {
      assert_eq!(pixel, (0, 0, 0));
    }
  }

  #[test]
  fn aspect_matches_width_over_height() {
    assert_eq!(Film::new(16, 9).aspect(), 16.0 / 9.0);
    assert_eq!(Film::new(1, 1).aspect(), 1.0);
    assert_eq!(Film::new(1, 4).aspect(), 0.25);
  }

  #[test]
  fn set_pixel_bottom_row_lands_in_last_array_row() {
    // y = 0 is "bottom" per the film's convention, and pixels are stored
    // row-major with row 0 at the top, so y = 0 should land in the very
    // last row of the backing array.
    let mut film = Film::new(3, 3);
    film.set_pixel(0, 0, (10, 20, 30));
    assert_eq!(film.pixels[6], (10, 20, 30)); // row 2 (last), col 0
  }

  #[test]
  fn set_pixel_top_row_lands_in_first_array_row() {
    let mut film = Film::new(3, 3);
    film.set_pixel(0, 2, (10, 20, 30));
    assert_eq!(film.pixels[0], (10, 20, 30)); // row 0 (first), col 0
  }

  #[test]
  fn set_pixel_different_columns_and_rows_do_not_collide() {
    // Regression test: an earlier version of the index formula ignored
    // width entirely, so every x = 0 pixel mapped to the same array slot
    // no matter what y was. Confirm distinct (x, y) land in distinct,
    // correctly-computed slots.
    let mut film = Film::new(3, 3);
    film.set_pixel(0, 0, (1, 0, 0));
    film.set_pixel(1, 0, (2, 0, 0));
    film.set_pixel(2, 0, (3, 0, 0));
    film.set_pixel(0, 1, (4, 0, 0));

    assert_eq!(film.pixels[6], (1, 0, 0)); // row 2, col 0
    assert_eq!(film.pixels[7], (2, 0, 0)); // row 2, col 1
    assert_eq!(film.pixels[8], (3, 0, 0)); // row 2, col 2
    assert_eq!(film.pixels[3], (4, 0, 0)); // row 1, col 0
  }

  #[test]
  fn set_pixel_out_of_bounds_is_ignored_not_panicking() {
    let mut film = Film::new(3, 3);
    // x == width and y == height are one past the valid range.
    film.set_pixel(3, 0, (9, 9, 9));
    film.set_pixel(0, 3, (9, 9, 9));
    // Nothing should have changed - still all black.
    for &pixel in &film.pixels {
      assert_eq!(pixel, (0, 0, 0));
    }
  }

  #[test]
  fn set_pixel_far_out_of_bounds_does_not_underflow_panic() {
    // Regression test: an earlier version computed `height - 1 - y`
    // before checking bounds, so a huge y would underflow (u32) and
    // panic. The bounds check must happen before any subtraction.
    let mut film = Film::new(3, 3);
    film.set_pixel(u32::MAX, 0, (9, 9, 9));
    film.set_pixel(0, u32::MAX, (9, 9, 9));
    for &pixel in &film.pixels {
      assert_eq!(pixel, (0, 0, 0));
    }
  }

  #[test]
  fn single_pixel_film_sets_its_only_pixel() {
    let mut film = Film::new(1, 1);
    film.set_pixel(0, 0, (5, 6, 7));
    assert_eq!(film.pixels[0], (5, 6, 7));
  }

  #[test]
  fn zero_sized_film_never_panics_on_set_pixel() {
    // width = 0 means every x (including 0) is already out of bounds,
    // so this should just hit the bounds check and no-op, never index
    // into an empty pixel buffer.
    let mut film = Film::new(0, 0);
    assert_eq!(film.pixels.len(), 0);
    film.set_pixel(0, 0, (1, 2, 3));
    assert_eq!(film.pixels.len(), 0);
  }

  #[test]
  fn save_writes_a_readable_png_with_correct_dimensions() {
    let film = Film::new(2, 2);
    let path = TempPngPath::new("film_test_save_roundtrip.png");
    film.save(path.as_str()).expect("save should succeed");

    let loaded = image::open(path.as_str())
      .expect("saved file should be a readable image")
      .to_rgb8();

    assert_eq!(loaded.width(), 2);
    assert_eq!(loaded.height(), 2);
  }

  #[test]
  fn save_preserves_pixel_colors_and_orientation() {
    // Bottom-left (x=0, y=0) in film space should end up at the bottom
    // of the saved image (row height-1), and top-right (x=1, y=1) at
    // the top (row 0) - confirming save() doesn't flip or transpose.
    let mut film = Film::new(2, 2);
    film.set_pixel(0, 0, (255, 0, 0)); // bottom-left: red
    film.set_pixel(1, 1, (0, 0, 255)); // top-right: blue

    let path = TempPngPath::new("film_test_save_orientation.png");
    film.save(path.as_str()).expect("save should succeed");

    let loaded = image::open(path.as_str())
      .expect("saved file should be a readable image")
      .to_rgb8();

    assert_eq!(loaded.get_pixel(0, 1).0, [255, 0, 0]); // image row 1 = bottom
    assert_eq!(loaded.get_pixel(1, 0).0, [0, 0, 255]); // image row 0 = top
  }

  #[test]
  fn save_on_untouched_film_produces_all_black_image() {
    let film = Film::new(2, 2);
    let path = TempPngPath::new("film_test_save_black.png");
    film.save(path.as_str()).expect("save should succeed");

    let loaded = image::open(path.as_str())
      .expect("saved file should be a readable image")
      .to_rgb8();

    for pixel in loaded.pixels() {
      assert_eq!(pixel.0, [0, 0, 0]);
    }
  }

  #[test]
  fn save_to_missing_directory_returns_err_instead_of_panicking() {
    let film = Film::new(1, 1);
    let bad_path = env::temp_dir()
      .join("film_test_missing_dir_xyz")
      .join("nested")
      .join("out.png");

    let result = film.save(bad_path.to_str().unwrap());
    assert!(result.is_err(), "expected save to a nonexistent directory to fail");
  }
}

