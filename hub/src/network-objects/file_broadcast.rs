use rocket::serde::{Deserialize, Serialize};

use crate::network_objects::file_packets::StoredFile;
use crate::network_objects::json_message::JsonMessage;
use crate::network_objects::packet_header::PacketHeader;

// one file for every render server at once (PUT /servers/files/<name>): the hub takes it from your
// device once and passes it on to all of them together. what comes back says how each one took it.
// only the hub has this one, a server just sees the usual PUT /files/<name>

// one server's part of it
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "rocket::serde")]
pub struct Delivery {
  pub server: String,           // the device's name
  pub file: Option<StoredFile>, // the file as that server keeps it, none if it didn't answer
  pub reason: Option<String>,   // why it isn't there, none when all of it is
}

// hub -> your device, file_broadcast
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "rocket::serde")]
pub struct FileBroadcast {
  pub header: PacketHeader,
  pub file: String,
  pub bytes: u64,
  pub checksum: String, // of all its bytes, as the hub got them (file_packets.rs)
  pub servers: Vec<Delivery>,
}

impl JsonMessage for FileBroadcast {
  fn header(&self) -> &PacketHeader { &self.header }
}
