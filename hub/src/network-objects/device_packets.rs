use std::net::{Ipv4Addr, SocketAddr};

use rocket::serde::{Deserialize, Serialize};

use crate::network_objects::json_message::JsonMessage;
use crate::network_objects::packet_header::PacketHeader;

// a render server, a peer of the hub's wg0, as it's stored in devices.json and sent back
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(crate = "rocket::serde")]
pub struct Device {
  pub name: String,
  pub id: u8,                 // last number of its address, 10.21.0.<id>
  pub public_key: String,     // the server's WireGuard key
  pub endpoint: String,       // the server's ip:port as it said, WireGuard follows it if it moves
  pub address: Ipv4Addr,      // the server's address on the hub's wg0
  pub hub_address: Ipv4Addr,  // the hub's
  pub hub_public_key: String, // the hub's wg0 key, the same for every server
  pub added: u64,             // unix time
}

// POST /devices: a server that should get a link
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "rocket::serde")]
pub struct AddDevice {
  pub header: PacketHeader,
  pub name: String,       // letters, digits, - and _, up to 32
  pub public_key: String, // the server's WireGuard public key
  pub endpoint: String,   // the server's public ip:port
}

impl AddDevice {
  // these end up in a script that runs as root, so nothing loose gets through
  pub fn check(&self) -> Result<(), String> {
    if !is_name(&self.name) {
      return Err(format!("name should be 1-32 letters, digits, - or _, got {:?}", self.name));
    }
    if !is_wg_key(&self.public_key) {
      return Err(format!("public_key is not a WireGuard key: {:?}", self.public_key));
    }
    match self.endpoint.parse::<SocketAddr>() {
      Ok(addr) if addr.port() != 0 => Ok(()),
      _ => Err(format!("endpoint should be ip:port, got {:?}", self.endpoint)),
    }
  }
}

pub fn is_name(text: &str) -> bool {
  (1..=32).contains(&text.len()) && text.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

// 32 bytes in base64: 43 characters and a '='
pub fn is_wg_key(text: &str) -> bool {
  let b = text.as_bytes();
  b.len() == 44 && b[43] == b'=' && b[..43].iter().all(|c| c.is_ascii_alphanumeric() || *c == b'+' || *c == b'/')
}

// answer to AddDevice: everything the server's wg0 needs
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "rocket::serde")]
pub struct DeviceAdded {
  pub header: PacketHeader,
  pub device: Device,
  pub hub_endpoint: String, // the hub's public ip:port, the server connects there
}

// GET /devices
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "rocket::serde")]
pub struct DeviceList {
  pub header: PacketHeader,
  pub devices: Vec<Device>,
}

// DELETE /devices/<name>
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "rocket::serde")]
pub struct DeviceRemoved {
  pub header: PacketHeader,
  pub device: Device,
}

impl JsonMessage for AddDevice {
  fn header(&self) -> &PacketHeader { &self.header }
}

impl JsonMessage for DeviceAdded {
  fn header(&self) -> &PacketHeader { &self.header }
}

impl JsonMessage for DeviceList {
  fn header(&self) -> &PacketHeader { &self.header }
}

impl JsonMessage for DeviceRemoved {
  fn header(&self) -> &PacketHeader { &self.header }
}
