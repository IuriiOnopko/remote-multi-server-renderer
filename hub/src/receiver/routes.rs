use std::sync::atomic::{AtomicU64, Ordering};

use rocket::http::Status;
use rocket::{Request, State};

use crate::network_objects::error_packet::ErrorPacket;
use crate::network_objects::json_message::JsonMessage;
use crate::network_objects::test_packet::{TestPacket, TestReply};
use crate::receiver::config::HubConfig;
use crate::receiver::reply::Reply;
use crate::receiver::wg_peer::WgPeer;

// ids for the packets the hub sends, 1, 2, 3, ...
#[derive(Default)]
pub struct NextId(AtomicU64);

impl NextId {
  pub fn take(&self) -> u64 {
    self.0.fetch_add(1, Ordering::Relaxed) + 1
  }
}

pub type Failed = (Status, Reply<ErrorPacket>);

// is the hub up, and can I reach it through the tunnel
#[get("/ping")]
pub fn ping(peer: WgPeer, config: &State<HubConfig>) -> String {
  format!("{} is up, you are {}\n", config.hub_name, peer.0)
}

// test message in -> test reply out
#[post("/test", data = "<text>")]
pub fn test(peer: WgPeer, text: String, config: &State<HubConfig>, ids: &State<NextId>)
  -> Result<Reply<TestReply>, Failed> {
  let fail = |status: Status, reply_to: Option<u64>, reason: String| {
    let packet = ErrorPacket::new(&config.hub_name, ids.take(), reply_to, status.code, reason);
    (status, Reply::new(packet))
  };

  // disassemble: text -> TestPacket, then read the header
  let packet = TestPacket::import_json(&text).map_err(|e| fail(Status::BadRequest, None, e.to_string()))?;
  let header = &packet.header;
  info!("{} from {} at {} (id {}): {:?}", header.kind, header.sender, peer.0, header.id, packet.text);

  if header.kind != "test" {
    let reason = format!("/test takes kind \"test\", got {:?}", header.kind);
    return Err(fail(Status::BadRequest, Some(header.id), reason));
  }

  Ok(Reply::new(packet.reply(&config.hub_name, ids.take(), peer.0)))
}

// whatever fails before a route answers: not a peer (403), no such route (404), body too big (413)
#[catch(default)]
pub fn error(status: Status, req: &Request) -> Failed {
  let hub_name = req.rocket().state::<HubConfig>().map_or("hub", |c| c.hub_name.as_str());
  let id = req.rocket().state::<NextId>().map_or(0, NextId::take);
  let packet = ErrorPacket::new(hub_name, id, None, status.code, status.reason_lossy().into());
  (status, Reply::new(packet))
}
