use std::net::IpAddr;

use rocket::serde::{Deserialize, Serialize};

use crate::network_objects::json_message::JsonMessage;
use crate::network_objects::packet_header::PacketHeader;

// test message, POST /test
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "rocket::serde")]
pub struct TestPacket {
  pub header: PacketHeader,
  pub text: String,
}

// what the hub sends back for it
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "rocket::serde")]
pub struct TestReply {
  pub header: PacketHeader,
  pub echo: String,  // the text that came in
  pub length: usize, // its length in characters
  pub peer: String,  // address it came from, as the hub sees it (10.8.0.x through the tunnel)
}

impl TestPacket {
  // sender and id are the hub's, reply_to is the id of this packet
  pub fn reply(&self, hub_name: &str, id: u64, peer: IpAddr) -> TestReply {
    TestReply {
      header: PacketHeader {
        kind: "test_reply".into(),
        sender: hub_name.into(),
        id,
        reply_to: Some(self.header.id),
      },
      echo: self.text.clone(),
      length: self.text.chars().count(),
      peer: peer.to_string(),
    }
  }
}

impl JsonMessage for TestPacket {
  fn header(&self) -> &PacketHeader { &self.header }
}

impl JsonMessage for TestReply {
  fn header(&self) -> &PacketHeader { &self.header }
}
