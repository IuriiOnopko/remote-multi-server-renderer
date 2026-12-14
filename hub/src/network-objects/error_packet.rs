use rocket::serde::{Deserialize, Serialize};

use crate::network_objects::json_message::JsonMessage;
use crate::network_objects::packet_header::PacketHeader;

// sent back instead of a reply: bad JSON, wrong kind, not a WireGuard peer, no such route
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "rocket::serde")]
pub struct ErrorPacket {
  pub header: PacketHeader,
  pub status: u16,    // same as the HTTP status
  pub reason: String,
}

impl ErrorPacket {
  pub fn new(hub_name: &str, id: u64, reply_to: Option<u64>, status: u16, reason: String) -> Self {
    ErrorPacket {
      header: PacketHeader { kind: "error".into(), sender: hub_name.into(), id, reply_to },
      status,
      reason,
    }
  }
}

impl JsonMessage for ErrorPacket {
  fn header(&self) -> &PacketHeader { &self.header }
}
