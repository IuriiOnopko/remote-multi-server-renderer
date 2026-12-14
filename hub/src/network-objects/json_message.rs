use rocket::serde::{Serialize, de::DeserializeOwned};
use rocket::serde::json::{self, Json, serde_json};

use crate::network_objects::packet_header::PacketHeader;

pub trait JsonMessage: Serialize + DeserializeOwned {
  fn header(&self) -> &PacketHeader;

  // message -> Json, ready to hand back from a route
  fn export_json(self) -> Json<Self> {
    Json(self)
  }

  // JSON text -> message, the "disassemble" step
  fn import_json(text: &str) -> Result<Self, serde_json::Error> {
    json::from_str(text)
  }
}
