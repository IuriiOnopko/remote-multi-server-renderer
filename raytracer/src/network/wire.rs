use glam::Vec3;

// compact binary form of everything that goes over the network: numbers back to back,
// little-endian, no names, no spaces. a Vec3 is 12 bytes, a pixel color 3

pub struct Writer {
  pub bytes: Vec<u8>,
}

impl Writer {
  pub fn new() -> Self {
    Self { bytes: Vec::new() }
  }

  pub fn u8(&mut self, v: u8) {
    self.bytes.push(v);
  }

  pub fn u32(&mut self, v: u32) {
    self.bytes.extend_from_slice(&v.to_le_bytes());
  }

  pub fn u64(&mut self, v: u64) {
    self.bytes.extend_from_slice(&v.to_le_bytes());
  }

  pub fn f32(&mut self, v: f32) {
    self.bytes.extend_from_slice(&v.to_le_bytes());
  }

  pub fn vec3(&mut self, v: Vec3) {
    self.f32(v.x);
    self.f32(v.y);
    self.f32(v.z);
  }

  // length first, then the bytes
  pub fn bytes(&mut self, b: &[u8]) {
    self.u32(b.len() as u32);
    self.bytes.extend_from_slice(b);
  }
}

// a broken or cut off message is an Err with the reason, never a panic
pub type WireResult<T> = Result<T, String>;

pub struct Reader<'a> {
  bytes: &'a [u8],
  pos: usize,
}

impl<'a> Reader<'a> {
  pub fn new(bytes: &'a [u8]) -> Self {
    Self { bytes, pos: 0 }
  }

  fn left(&self) -> usize {
    self.bytes.len() - self.pos
  }

  fn take(&mut self, n: usize) -> WireResult<&'a [u8]> {
    if self.left() < n {
      return Err(format!("message cut off at byte {}", self.pos));
    }
    let taken = &self.bytes[self.pos..self.pos + n];
    self.pos += n;
    Ok(taken)
  }

  pub fn u8(&mut self) -> WireResult<u8> {
    Ok(self.take(1)?[0])
  }

  pub fn u32(&mut self) -> WireResult<u32> {
    Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
  }

  pub fn u64(&mut self) -> WireResult<u64> {
    Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
  }

  pub fn f32(&mut self) -> WireResult<f32> {
    Ok(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
  }

  pub fn vec3(&mut self) -> WireResult<Vec3> {
    Ok(Vec3::new(self.f32()?, self.f32()?, self.f32()?))
  }

  pub fn bytes(&mut self) -> WireResult<&'a [u8]> {
    let n = self.u32()? as usize;
    self.take(n)
  }

  // how many items follow, each at least `size` bytes. checked against what is left, so a
  // broken count can't make the reader allocate gigabytes
  pub fn count(&mut self, size: usize) -> WireResult<usize> {
    let n = self.u32()? as usize;
    if n.saturating_mul(size) > self.left() {
      return Err(format!("count {n} at byte {} is more than the message holds", self.pos - 4));
    }
    Ok(n)
  }

  // how far it has read, so delta.rs can tell where each part of a scene starts and ends
  pub fn pos(&self) -> usize {
    self.pos
  }

  // everything was read (a message with extra bytes on the end is broken too)
  pub fn finish(&self) -> WireResult<()> {
    if self.left() == 0 { Ok(()) } else { Err(format!("{} extra bytes at the end", self.left())) }
  }
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;

  /// Every kind of value the `Writer` writes comes back unchanged from a `Reader`, in the same order, with
  /// nothing left over at the end.
  #[test]
  fn values_read_back_in_the_order_they_were_written() {
    let mut w = Writer::new();
    w.u8(7);
    w.u32(123_456);
    w.u64(u64::MAX - 1);
    w.f32(-2.5);
    w.vec3(Vec3::new(1.0, 0.25, -8.0));
    w.bytes(b"abc");

    let mut r = Reader::new(&w.bytes);
    assert_eq!(r.u8(), Ok(7));
    assert_eq!(r.u32(), Ok(123_456));
    assert_eq!(r.u64(), Ok(u64::MAX - 1));
    assert_eq!(r.f32(), Ok(-2.5));
    assert_eq!(r.vec3(), Ok(Vec3::new(1.0, 0.25, -8.0)));
    assert_eq!(r.bytes(), Ok(&b"abc"[..]));
    assert_eq!(r.finish(), Ok(()));
  }

  /// A `Vec3` takes exactly 12 bytes, and a byte string a 4-byte length plus its bytes, with no padding.
  #[test]
  fn sizes_are_as_compact_as_promised() {
    let mut w = Writer::new();
    w.vec3(Vec3::ONE);
    assert_eq!(w.bytes.len(), 12);
    w.bytes(&[1, 2, 3]);
    assert_eq!(w.bytes.len(), 12 + 4 + 3);
  }

  /// A message that ends early, in the middle of a number or before the end of a byte string its length
  /// promised, gives an error instead of a panic.
  #[test]
  fn cut_off_message_is_an_error_not_a_panic() {
    let mut w = Writer::new();
    w.u32(5);
    let mut r = Reader::new(&w.bytes[..3]);
    assert!(r.u32().is_err());

    // A byte string whose length runs past the end of the message.
    let mut w = Writer::new();
    w.u32(1000);
    w.u8(1);
    assert!(Reader::new(&w.bytes).bytes().is_err());
  }

  /// `count` refuses an item count that couldn't fit in the rest of the message, so a corrupt count can't make
  /// the reader set aside a huge vector, and accepts one that fits.
  #[test]
  fn count_bigger_than_the_message_is_rejected() {
    let mut w = Writer::new();
    w.u32(u32::MAX);
    assert!(Reader::new(&w.bytes).count(12).is_err());

    let mut w = Writer::new();
    w.u32(2);
    w.vec3(Vec3::ZERO);
    w.vec3(Vec3::ZERO);
    assert_eq!(Reader::new(&w.bytes).count(12), Ok(2));
  }

  /// `finish` reports bytes left over after the last field, which would mean both sides disagree about a
  /// message's layout.
  #[test]
  fn extra_bytes_are_noticed() {
    let r = Reader::new(&[1, 2]);
    assert!(r.finish().is_err());
  }
}
