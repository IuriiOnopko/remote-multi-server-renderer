use rocket::serde::{Deserialize, Serialize};

use crate::network_objects::json_message::JsonMessage;
use crate::network_objects::packet_header::PacketHeader;
use crate::network_objects::server_packets::ServerInfo;

// what the hub knows about one render server, as it's kept in servers_file and sent to your devices
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(crate = "rocket::serde")]
pub struct ServerRecord {
  pub name: String,               // the device's name
  pub address: String,            // where the hub reaches its render server, 10.21.0.x:7878
  pub reachable: bool,            // the last call got an answer
  pub last_seen: Option<u64>,     // unix time of the last answer
  pub last_error: Option<String>, // why the last call didn't get one
  pub info: Option<ServerInfo>,   // the last status it sent
}

// GET /servers
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "rocket::serde")]
pub struct ServerList {
  pub header: PacketHeader,
  pub servers: Vec<ServerRecord>,
}

impl JsonMessage for ServerList {
  fn header(&self) -> &PacketHeader { &self.header }
}
