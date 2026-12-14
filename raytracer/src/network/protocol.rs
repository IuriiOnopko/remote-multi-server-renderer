use std::io::{self, Read, Write};

use crate::raytracer::camera::Camera;
use crate::network::wire::{Reader, WireResult, Writer};

// what the client and the render servers say to each other (the arrows in the proposal's diagram).
// every message is one frame: [u32 length][u8 kind][fields in wire.rs form]

pub const VERSION: u32 = 3; // version 2: a task's pixels can come back packed (Packed)
                            // version 3: a probe has a size, small to large
pub const PORT: u16 = 7878; // used when an address has no port

// first thing in Hello, so a stray connection from something else is turned away
const MAGIC: u32 = u32::from_le_bytes(*b"CS16");
// biggest frame either side reads; a scene with the earth texture and the vase is a few MB
pub const MAX_FRAME: usize = 256 << 20;
// biggest image a job may ask for, the pixel order alone takes 4 bytes a pixel (4096 x 4096)
pub const MAX_PIXELS: u32 = 1 << 24;
pub const MAX_N: u32 = 16; // 256 samples per pixel
// scenes (and jobs) a server keeps per connection. the client counts the same way, so both always
// agree on which scenes the server still has (the viewer sends a new scene every time something moves)
pub const KEEP: usize = 4;

pub enum Msg {
  // client -> server
  Hello { version: u32 },
  Scene { id: u64, bytes: Vec<u8> }, // "scene sent once", kept by the server under its id
  Job { id: u32, scene: u64, camera: Camera, width: u32, height: u32, n: u32, seed: u64 },
  Task { job: u32, task: u32, start: u32, count: u32 }, // pixel array: order[start..start + count]
  Drop { job: u32, tasks: Vec<u32> },                   // take these out of the queue if not started
  Probe { size: u32 },                                  // sample task on the benchmark scene
                                                        // at size 0, 1 or 2 (scenes::PROBES)
  Patch { id: u64, base: u64, bytes: Vec<u8> },         // scene `id` as a patch of scene `base` the server has (delta.rs)

  // server -> client
  Welcome { version: u32, threads: u32 },
  Done { job: u32, task: u32, secs: f32, load: u32, rgb: Vec<u8> }, // resolved pixels + compute time
  Dropped { job: u32, tasks: Vec<u32> },                            // the ones really taken out
  Probed { secs: f32, samples: u32, threads: u32, load: u32, os_load: f32 },
  Error { text: String },
  Packed { job: u32, task: u32, secs: f32, load: u32, bytes: Vec<u8> }, // Done with the pixels sorted and deflated (pack.rs)
}

impl Msg {
  fn kind(&self) -> u8 {
    match self {
      Msg::Hello { .. } => 1,
      Msg::Scene { .. } => 2,
      Msg::Job { .. } => 3,
      Msg::Task { .. } => 4,
      Msg::Drop { .. } => 5,
      Msg::Probe { .. } => 6,
      Msg::Patch { .. } => 7,
      Msg::Welcome { .. } => 101,
      Msg::Done { .. } => 102,
      Msg::Dropped { .. } => 103,
      Msg::Probed { .. } => 104,
      Msg::Error { .. } => 105,
      Msg::Packed { .. } => 106,
    }
  }

  // the whole frame, length included, ready to write
  pub fn encode(&self) -> Vec<u8> {
    let mut w = Writer::new();
    w.u32(0); // length, filled in at the end
    w.u8(self.kind());
    match self {
      Msg::Hello { version } => {
        w.u32(MAGIC);
        w.u32(*version);
      }
      Msg::Scene { id, bytes } => {
        w.u64(*id);
        w.bytes(bytes);
      }
      Msg::Job { id, scene, camera, width, height, n, seed } => {
        w.u32(*id);
        w.u64(*scene);
        camera.encode(&mut w);
        w.u32(*width);
        w.u32(*height);
        w.u32(*n);
        w.u64(*seed);
      }
      Msg::Task { job, task, start, count } => {
        for v in [*job, *task, *start, *count] {
          w.u32(v);
        }
      }
      Msg::Drop { job, tasks } | Msg::Dropped { job, tasks } => {
        w.u32(*job);
        w.u32(tasks.len() as u32);
        for &t in tasks {
          w.u32(t);
        }
      }
      Msg::Probe { size } => w.u32(*size),
      // the patch: the scene it makes, the scene it's for, its bytes
      Msg::Patch { id, base, bytes } => {
        w.u64(*id);
        w.u64(*base);
        w.bytes(bytes);
      }
      Msg::Welcome { version, threads } => {
        w.u32(*version);
        w.u32(*threads);
      }
      Msg::Done { job, task, secs, load, rgb } => {
        w.u32(*job);
        w.u32(*task);
        w.f32(*secs);
        w.u32(*load);
        w.bytes(rgb);
      }
      Msg::Probed { secs, samples, threads, load, os_load } => {
        w.f32(*secs);
        w.u32(*samples);
        w.u32(*threads);
        w.u32(*load);
        w.f32(*os_load);
      }
      Msg::Error { text } => w.bytes(text.as_bytes()),
      // laid out like Done
      Msg::Packed { job, task, secs, load, bytes } => {
        w.u32(*job);
        w.u32(*task);
        w.f32(*secs);
        w.u32(*load);
        w.bytes(bytes);
      }
    }
    let length = (w.bytes.len() - 4) as u32;
    w.bytes[..4].copy_from_slice(&length.to_le_bytes());
    w.bytes
  }

  // a frame without its length: the kind byte, then the fields
  pub fn decode(frame: &[u8]) -> WireResult<Msg> {
    let mut r = Reader::new(frame);
    let msg = match r.u8()? {
      1 => {
        if r.u32()? != MAGIC {
          return Err("not a ray tracer client".to_string());
        }
        Msg::Hello { version: r.u32()? }
      }
      2 => Msg::Scene { id: r.u64()?, bytes: r.bytes()?.to_vec() },
      3 => Msg::Job {
        id: r.u32()?,
        scene: r.u64()?,
        camera: Camera::decode(&mut r)?,
        width: r.u32()?,
        height: r.u32()?,
        n: r.u32()?,
        seed: r.u64()?,
      },
      4 => Msg::Task { job: r.u32()?, task: r.u32()?, start: r.u32()?, count: r.u32()? },
      kind @ (5 | 103) => {
        let job = r.u32()?;
        let mut tasks = Vec::new();
        for _ in 0..r.count(4)? {
          tasks.push(r.u32()?);
        }
        if kind == 5 { Msg::Drop { job, tasks } } else { Msg::Dropped { job, tasks } }
      }
      6 => Msg::Probe { size: r.u32()? },
      7 => Msg::Patch { id: r.u64()?, base: r.u64()?, bytes: r.bytes()?.to_vec() },
      101 => Msg::Welcome { version: r.u32()?, threads: r.u32()? },
      102 => Msg::Done { job: r.u32()?, task: r.u32()?, secs: r.f32()?, load: r.u32()?, rgb: r.bytes()?.to_vec() },
      104 => Msg::Probed { secs: r.f32()?, samples: r.u32()?, threads: r.u32()?, load: r.u32()?, os_load: r.f32()? },
      105 => Msg::Error { text: String::from_utf8_lossy(r.bytes()?).into_owned() },
      106 => Msg::Packed { job: r.u32()?, task: r.u32()?, secs: r.f32()?, load: r.u32()?, bytes: r.bytes()?.to_vec() },
      kind => return Err(format!("unknown message kind {kind}")),
    };
    r.finish()?;
    Ok(msg)
  }
}

pub fn read_msg(stream: &mut impl Read) -> io::Result<Msg> {
  let mut length = [0u8; 4];
  stream.read_exact(&mut length)?;
  let length = u32::from_le_bytes(length) as usize;
  if length == 0 || length > MAX_FRAME {
    return Err(invalid(format!("frame of {length} bytes")));
  }
  let mut frame = vec![0u8; length];
  stream.read_exact(&mut frame)?;
  Msg::decode(&frame).map_err(invalid)
}

pub fn write_msg(stream: &mut impl Write, msg: &Msg) -> io::Result<()> {
  stream.write_all(&msg.encode())?;
  stream.flush()
}

pub fn invalid(reason: impl Into<String>) -> io::Error {
  io::Error::new(io::ErrorKind::InvalidData, reason.into())
}

// "10.0.0.2" -> "10.0.0.2:7878", an address with a port stays as it is
pub fn with_port(addr: &str) -> String {
  let has_port = match addr.rsplit_once(':') {
    Some((host, port)) => !host.is_empty() && port.parse::<u16>().is_ok() && (!host.contains(':') || host.ends_with(']')),
    None => false,
  };
  if has_port { addr.to_string() } else { format!("{addr}:{PORT}") }
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;
  use glam::Vec3;

  /// Encodes a message into a frame and reads it back, the way it crosses a socket.
  fn round_trip(msg: &Msg) -> Msg {
    let frame = msg.encode();
    read_msg(&mut &frame[..]).expect("should read back")
  }

  /// A task only says where its pixels start in the shared shuffled order and how many there are, so its frame
  /// is 21 bytes, however many pixels it covers.
  #[test]
  fn task_messages_are_tiny() {
    // 4 bytes of length, 1 of kind, then job, task, start and count at 4 bytes each.
    let frame = Msg::Task { job: 1, task: 2, start: 3, count: 4096 }.encode();
    assert_eq!(frame.len(), 4 + 1 + 16);
  }

  /// Every kind of message, in both directions, survives encoding and decoding: the kind matches, and encoding
  /// the decoded message gives the identical frame, so every field came back.
  #[test]
  fn every_message_reads_back_the_same() {
    let camera = Camera::new(Vec3::new(0.0, 2.0, 9.0), Vec3::ZERO, Vec3::Y, 45.0, 4.0 / 3.0);
    let msgs = vec![
      Msg::Hello { version: VERSION },
      Msg::Scene { id: 99, bytes: vec![1, 2, 3] },
      Msg::Job { id: 5, scene: 99, camera, width: 64, height: 48, n: 3, seed: 7 },
      Msg::Task { job: 5, task: 1, start: 10, count: 20 },
      Msg::Drop { job: 5, tasks: vec![3, 4] },
      Msg::Probe { size: 2 },
      Msg::Patch { id: 100, base: 99, bytes: vec![4, 5, 6] },
      Msg::Welcome { version: VERSION, threads: 8 },
      Msg::Done { job: 5, task: 1, secs: 0.25, load: 2, rgb: vec![9; 60] },
      Msg::Dropped { job: 5, tasks: vec![4] },
      Msg::Probed { secs: 0.5, samples: 1000, threads: 4, load: 1, os_load: 0.75 },
      Msg::Error { text: "no job 3".to_string() },
      Msg::Packed { job: 5, task: 1, secs: 0.25, load: 2, bytes: vec![9; 20] },
    ];
    for msg in &msgs {
      let back = round_trip(msg);
      assert_eq!(back.kind(), msg.kind());
      // Re-encoding to the identical frame means every field came back.
      assert_eq!(back.encode(), msg.encode());
    }
  }

  /// Frames written back to back into one stream are read back one at a time, and reading past the last one is
  /// an error rather than a hang or garbage.
  #[test]
  fn several_messages_in_a_row_come_apart_again() {
    let mut stream = Vec::new();
    write_msg(&mut stream, &Msg::Probe { size: 1 }).unwrap();
    write_msg(&mut stream, &Msg::Task { job: 1, task: 1, start: 0, count: 5 }).unwrap();
    let mut input = &stream[..];
    assert!(matches!(read_msg(&mut input).unwrap(), Msg::Probe { size: 1 }));
    assert!(matches!(read_msg(&mut input).unwrap(), Msg::Task { count: 5, .. }));
    assert!(read_msg(&mut input).is_err()); // Nothing is left in the stream.
  }

  /// Frames that can't be trusted are rejected: a length beyond `MAX_FRAME`, an unknown message kind, a Hello
  /// without the farm's magic number, and a frame with bytes left over after its fields.
  #[test]
  fn bad_frames_are_errors() {
    // A length bigger than any real frame.
    let mut huge = Vec::new();
    huge.extend_from_slice(&(MAX_FRAME as u32 + 1).to_le_bytes());
    assert!(read_msg(&mut &huge[..]).is_err());
    // An unknown message kind.
    assert!(Msg::decode(&[77]).is_err());
    // A Hello from a program that isn't this client: the wrong magic number.
    let mut w = Writer::new();
    w.u8(1);
    w.u32(12345);
    w.u32(VERSION);
    assert!(Msg::decode(&w.bytes).is_err());
    // A Probe frame with one byte too many after its fields.
    let mut frame = Msg::Probe { size: 0 }.encode();
    frame.push(0);
    frame[..4].copy_from_slice(&6u32.to_le_bytes());
    assert!(read_msg(&mut &frame[..]).is_err());
  }

  /// An address without a port gets the default 7878; one that has a port, a bracketed IPv6 address included,
  /// is left as it is.
  #[test]
  fn with_port_adds_the_default_port_only_when_missing() {
    assert_eq!(with_port("10.0.0.2"), "10.0.0.2:7878");
    assert_eq!(with_port("10.0.0.2:9000"), "10.0.0.2:9000");
    assert_eq!(with_port("pi.local"), "pi.local:7878");
    assert_eq!(with_port("[fd00::2]:9000"), "[fd00::2]:9000");
  }
}
