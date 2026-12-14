use std::convert::Infallible;

use rocket::request::{FromRequest, Outcome, Request};
use rocket::serde::{Deserialize, Serialize};

use crate::network_objects::json_message::JsonMessage;
use crate::network_objects::packet_header::PacketHeader;

// files your devices pass on to a render server through the hub: models (.obj), textures, .blend
// files. a file goes up as the plain bytes of a PUT, not a JSON packet, what comes back is JSON.
// the server crate reads this same file (server/src/network-objects/mod.rs)

// a file as a server keeps it
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(crate = "rocket::serde")]
pub struct StoredFile {
  pub name: String,
  pub bytes: u64,               // so far, while it's still coming
  pub stored: u64,              // unix time it came, or started coming
  pub checksum: Option<String>, // of all its bytes (Checksum), none while it's still coming
  pub ready: bool,              // all of it is there, a render can use it
}

// server -> hub, the answer about one file. kind says what happened: file_stored (PUT /files/<name>,
// all of it written, ready) or file_removed (DELETE /files/<name>)
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "rocket::serde")]
pub struct FileReport {
  pub header: PacketHeader,
  pub server: String,
  pub file: StoredFile,
}

// server -> hub, GET /files: every file it has, the ones still coming with ready false
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "rocket::serde")]
pub struct FileList {
  pub header: PacketHeader,
  pub server: String,
  pub files: Vec<StoredFile>,
}

// a file's name is its name on the server's disk: letters, digits, - _ and ., not starting with a
// dot (so never . or .., and the server's own dot files stay its own)
pub fn check_file(name: &str) -> Result<(), String> {
  let ok = (1..=64).contains(&name.len())
    && !name.starts_with('.')
    && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c == b'.');
  if ok { Ok(()) } else { Err(format!("file should be 1-64 letters, digits, - _ or ., not starting with ., got {name:?}")) }
}

// fnv-1a, 64 bits, as 16 hex digits. both ends work it out, so the hub can tell the server got
// every byte it sent
pub struct Checksum(u64);

impl Checksum {
  pub fn new() -> Checksum {
    Checksum(0xcbf2_9ce4_8422_2325)
  }

  pub fn update(&mut self, bytes: &[u8]) {
    for &b in bytes {
      self.0 = (self.0 ^ b as u64).wrapping_mul(0x0100_0000_01b3);
    }
  }

  pub fn hex(&self) -> String {
    format!("{:016x}", self.0)
  }
}

pub fn checksum(bytes: &[u8]) -> String {
  let mut sum = Checksum::new();
  sum.update(bytes);
  sum.hex()
}

// request guard: the id of a packet that isn't JSON (a file's bytes) comes in its X-Packet-Id
// header, the answer's reply_to. none if it's missing
pub struct PacketId(pub Option<u64>);

#[rocket::async_trait]
impl<'r> FromRequest<'r> for PacketId {
  type Error = Infallible;

  async fn from_request(req: &'r Request<'_>) -> Outcome<Self, Self::Error> {
    Outcome::Success(PacketId(req.headers().get_one("X-Packet-Id").and_then(|id| id.parse().ok())))
  }
}

impl JsonMessage for FileReport {
  fn header(&self) -> &PacketHeader { &self.header }
}

impl JsonMessage for FileList {
  fn header(&self) -> &PacketHeader { &self.header }
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;

  /// `checksum` is FNV-1a 64 and gives the published values, and feeding a `Checksum` in pieces gives the same
  /// result as hashing everything at once, so a file can be checked as it arrives.
  #[test]
  fn checksum_is_fnv1a() {
    assert_eq!(checksum(b""), "cbf29ce484222325");
    assert_eq!(checksum(b"a"), "af63dc4c8601ec8c"); // The published FNV-1a 64 values.
    let mut sum = Checksum::new();
    sum.update(b"fo");
    sum.update(b"obar");
    assert_eq!(sum.hex(), checksum(b"foobar")); // Hashing in pieces gives the same result.
  }

  /// `check_file` accepts plain file names and rejects anything that could reach outside the files folder or
  /// isn't a plain name: empty and dot names, hidden files, paths, spaces, and names over 64 characters.
  #[test]
  fn file_names_stay_in_the_folder() {
    for name in ["vase.obj", "table_2.blend", "earth-map.jpg", "a"] {
      assert!(check_file(name).is_ok(), "{name}");
    }
    for name in ["", ".", "..", ".hidden", "../vase.obj", "models/vase.obj", "a b.obj", &"x".repeat(65)] {
      assert!(check_file(name).is_err(), "{name}");
    }
  }
}
