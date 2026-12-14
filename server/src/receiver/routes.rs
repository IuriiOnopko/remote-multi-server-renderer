use std::sync::atomic::{AtomicU64, Ordering};

use rocket::http::Status;
use rocket::{Request, State};

use crate::files::store::Files;
use crate::jobs::store::{Jobs, now};
use crate::network_objects::error_packet::ErrorPacket;
use crate::network_objects::packet_header::PacketHeader;
use crate::network_objects::server_packets::{ServerInfo, ServerStatus};
use crate::receiver::config::ServerConfig;
use crate::receiver::from_hub::FromHub;
use crate::receiver::reply::Reply;

// ids for the packets the server sends, 1, 2, 3, ...
#[derive(Default)]
pub struct NextId(AtomicU64);

impl NextId {
  pub fn take(&self) -> u64 {
    self.0.fetch_add(1, Ordering::Relaxed) + 1
  }
}

// when the server started, unix time
pub struct UpSince(pub u64);

impl UpSince {
  pub fn now() -> Self { UpSince(now()) }
}

pub type Failed = (Status, Reply<ErrorPacket>);

pub fn header(kind: &str, config: &ServerConfig, ids: &NextId, reply_to: Option<u64>) -> PacketHeader {
  PacketHeader { kind: kind.into(), sender: config.server_name.clone(), id: ids.take(), reply_to }
}

pub fn fail(config: &ServerConfig, ids: &NextId, status: Status, reply_to: Option<u64>, reason: String) -> Failed {
  (status, Reply::new(ErrorPacket::new(&config.server_name, ids.take(), reply_to, status.code, reason)))
}

// is the server up, and does it see the hub
#[get("/ping")]
pub fn ping(hub: FromHub, config: &State<ServerConfig>) -> String {
  format!("{} is up, you are {}\n", config.server_name, hub.0)
}

// who the server is, what it can do, every job and every file it has
#[get("/status")]
pub fn status(_hub: FromHub, config: &State<ServerConfig>, ids: &State<NextId>, jobs: &State<Jobs>,
  files: &State<Files>, up: &State<UpSince>) -> Reply<ServerStatus> {
  let store = jobs.0.lock().unwrap();
  let jobs = store.jobs.keys().filter_map(|name| store.report(name)).collect();
  let files = files.0.lock().unwrap().list();
  let threads = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
  let info = ServerInfo { name: config.server_name.clone(), threads, up_since: up.0, jobs, files };
  Reply::new(ServerStatus { header: header("server_status", config, ids, None), info })
}

// whatever fails before a route answers: not the hub (403), no such route (404), body too big (413)
#[catch(default)]
pub fn error(status: Status, req: &Request) -> Failed {
  let name = req.rocket().state::<ServerConfig>().map_or("render", |c| c.server_name.as_str());
  let id = req.rocket().state::<NextId>().map_or(0, NextId::take);
  let packet = ErrorPacket::new(name, id, None, status.code, status.reason_lossy().into());
  (status, Reply::new(packet))
}
