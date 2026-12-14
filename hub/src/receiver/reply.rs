use rocket::http::Header;
use rocket::serde::json::Json;

use crate::network_objects::json_message::JsonMessage;

// any packet as a response: the JSON body, plus kind and id copied into HTTP headers so they can be
// read off the response (curl -i) without taking the body apart
#[derive(Responder)]
pub struct Reply<M> {
  packet: Json<M>,
  kind: Header<'static>, // X-Packet-Kind
  id: Header<'static>,   // X-Packet-Id
}

impl<M: JsonMessage> Reply<M> {
  pub fn new(packet: M) -> Self {
    let kind = Header::new("X-Packet-Kind", packet.header().kind.clone());
    let id = Header::new("X-Packet-Id", packet.header().id.to_string());
    Reply { packet: packet.export_json(), kind, id }
  }
}
