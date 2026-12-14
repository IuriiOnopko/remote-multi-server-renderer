use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

use rocket::figment::Figment;
use rocket::http::Status;
use rocket::local::blocking::{Client, LocalResponse};
use rocket::serde::json::{self, Json};

use crate::network_objects::device_packets::Device;
use crate::network_objects::error_packet::ErrorPacket;
use crate::network_objects::json_message::JsonMessage;
use crate::network_objects::packet_header::PacketHeader;
use crate::network_objects::server_list::{ServerList, ServerRecord};
use crate::network_objects::server_packets::{Job, JobData, JobReport, JobState, RunJob, ServerInfo, ServerStatus};

pub const LAPTOP: &str = "tcp:10.8.0.2:51000"; // A device inside the WireGuard tunnel.
pub const LAN: &str = "tcp:192.168.1.50:51000"; // Outside the tunnel.

/// A local port that nothing listens on once this returns: it is bound and released at once.
pub fn free_port() -> u16 {
  TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// A job record as a render server reports it: stored and not run yet.
fn job(name: &str, bytes: u64, log: String) -> Job {
  Job {
    name: name.into(),
    state: JobState::Stored,
    bytes,
    stored: 1,
    started: None,
    finished: None,
    exit_code: None,
    output_bytes: None,
    progress: None,
    log,
  }
}

/// The header a fake render server puts on its answers.
pub fn fake_header(kind: &str, reply_to: Option<u64>) -> PacketHeader {
  PacketHeader { kind: kind.into(), sender: "fake-render".into(), id: 1, reply_to }
}

// A stand-in for a render server (final-project/server) on a real socket, so the hub's HTTP client really
// connects. It answers like the real one, and fake_store writes the header it received into the job's
// log, so the tests can see what the hub sent.
#[get("/status")]
pub fn fake_status() -> Json<ServerStatus> {
  let info = ServerInfo { name: "fake-render".into(), threads: 4, up_since: 1, jobs: vec![job("frame-1", 3, String::new())], files: vec![] };
  Json(ServerStatus { header: fake_header("server_status", None), info })
}

#[post("/jobs", data = "<packet>")]
fn fake_store(packet: Json<JobData>) -> Json<JobReport> {
  let JobData { header, job: name, data } = packet.into_inner();
  let log = format!("{} {} {}", header.kind, header.sender, header.id);
  let job = job(&name, data.len() as u64, log);
  Json(JobReport { header: fake_header("job_stored", Some(header.id)), server: "fake-render".into(), job })
}

#[post("/run", data = "<packet>")]
fn fake_run(packet: Json<RunJob>) -> Json<JobReport> {
  let RunJob { header, job: name } = packet.into_inner();
  let mut job = job(&name, 3, String::new());
  job.state = JobState::Running;
  Json(JobReport { header: fake_header("job_started", Some(header.id)), server: "fake-render".into(), job })
}

#[get("/jobs/<name>")]
fn fake_get(name: &str) -> (Status, Json<ErrorPacket>) {
  (Status::NotFound, Json(ErrorPacket::new("fake-render", 1, None, 404, format!("no job called {name:?}"))))
}

/// Starts the fake render server with its status and job routes and returns its port.
fn fake_render_server() -> u16 {
  fake_server(routes![fake_status, fake_store, fake_run, fake_get])
}

/// Launches a Rocket server with the given routes on its own thread and returns its port once it accepts
/// connections.
pub fn fake_server(routes: Vec<rocket::Route>) -> u16 {
  let port = free_port();
  std::thread::spawn(move || {
    let figment = rocket::Config::figment().merge(("address", "127.0.0.1")).merge(("port", port));
    let fake = rocket::custom(figment).mount("/", routes);
    let _ = rocket::execute(fake.launch());
  });
  for _ in 0..200 {
    if TcpStream::connect(("127.0.0.1", port)).is_ok() {
      return port;
    }
    std::thread::sleep(Duration::from_millis(10));
  }
  panic!("the fake render server didn't start");
}

/// A hub with one device, render-1, whose render server is on this machine at `server_port`. Returns the client
/// and the path of the hub's servers file.
pub fn farm_hub(test: &str, server_port: u16) -> (Client, PathBuf) {
  let (figment, servers_file) = farm_figment(test, server_port);
  (Client::tracked(crate::hub(figment)).unwrap(), servers_file)
}

/// The configuration `farm_hub` uses, for tests that change part of it. Each test gets its own devices and
/// servers files, and `poll_secs` is 0, so the hub only asks for a status when a test does.
pub fn farm_figment(test: &str, server_port: u16) -> (Figment, PathBuf) {
  let dir = std::env::temp_dir();
  let devices_file = dir.join(format!("hub-{}-{test}-devices.json", std::process::id()));
  let servers_file = dir.join(format!("hub-{}-{test}-servers.json", std::process::id()));
  let _ = std::fs::remove_file(&servers_file);

  let device = Device {
    name: "render-1".into(),
    id: 2,
    public_key: format!("{:A<43}=", "serverA"),
    endpoint: "203.0.113.5:51820".into(),
    address: Ipv4Addr::LOCALHOST, // 10.21.0.2 on the real hub.
    hub_address: Ipv4Addr::new(10, 21, 0, 1),
    hub_public_key: format!("fakehubkey{:033}=", 0),
    added: 0,
  };
  std::fs::write(&devices_file, json::to_string(&vec![device]).unwrap()).unwrap();

  let figment = rocket::Config::figment()
    .merge(("hub_name", "pi-hub"))
    .merge(("wg_subnet", "10.8.0.0/24"))
    .merge(("devices_file", &devices_file))
    .merge(("servers_file", &servers_file))
    .merge(("server_port", server_port))
    .merge(("poll_secs", 0));
  (figment, servers_file)
}

/// A job_data packet from the laptop with packet id 7.
fn job_data(job: &str, data: &str) -> JobData {
  let header = PacketHeader { kind: "job_data".into(), sender: "laptop".into(), id: 7, reply_to: None };
  JobData { header, job: job.into(), data: data.into() }
}

/// Asks the hub for its server list from inside the tunnel and returns the records.
fn servers(client: &Client) -> Vec<ServerRecord> {
  let response = client.get("/servers").remote(LAPTOP).dispatch();
  assert_eq!(response.headers().get_one("X-Packet-Kind"), Some("server_list"));
  ServerList::import_json(&response.into_string().unwrap()).unwrap().servers
}

/// Parses the error packet the hub sends back when a request fails.
pub fn error_of(response: LocalResponse) -> ErrorPacket {
  ErrorPacket::import_json(&response.into_string().unwrap()).unwrap()
}

/// A job sent to render-1 through the hub reaches the render server, and its report comes back. The hub puts
/// its own header on the packet both ways, with `reply_to` pointing at the laptop's packet. Running the job
/// comes back as job_started.
#[test]
fn job_goes_through_to_the_server() {
  let (client, _) = farm_hub("job", fake_render_server());
  let response = client.post("/servers/render-1/jobs").remote(LAPTOP).json(&job_data("frame-1", "abc")).dispatch();

  assert_eq!(response.status(), Status::Ok);
  assert_eq!(response.headers().get_one("X-Packet-Kind"), Some("job_stored"));
  let report = JobReport::import_json(&response.into_string().unwrap()).unwrap();
  assert_eq!(report.header.sender, "pi-hub"); // The hub's header on the way back...
  assert_eq!(report.header.reply_to, Some(7));
  assert_eq!(report.server, "fake-render");
  assert_eq!(report.job.bytes, 3);
  assert!(report.job.log.starts_with("job_data pi-hub "), "{}", report.job.log); // ...and on the way there.

  let header = PacketHeader { kind: "run_job".into(), sender: "laptop".into(), id: 8, reply_to: None };
  let run = RunJob { header, job: "frame-1".into() };
  let response = client.post("/servers/render-1/run").remote(LAPTOP).json(&run).dispatch();
  assert_eq!(response.headers().get_one("X-Packet-Kind"), Some("job_started"));
  assert_eq!(JobReport::import_json(&response.into_string().unwrap()).unwrap().job.state, JobState::Running);
}

/// Asking for the server list asks each render server for its status and records what it said: reachable, when
/// it was last seen, and its name, threads and jobs. The same records are written to the servers file.
#[test]
fn status_is_recorded() {
  let (client, servers_file) = farm_hub("status", fake_render_server());
  let records = servers(&client);

  assert_eq!(records.len(), 1);
  let record = &records[0];
  assert_eq!(record.name, "render-1");
  assert!(record.reachable);
  assert!(record.last_seen.is_some());
  assert_eq!(record.last_error, None);
  let info = record.info.as_ref().unwrap();
  assert_eq!(info.name, "fake-render");
  assert_eq!(info.threads, 4);
  assert_eq!(info.jobs[0].name, "frame-1");

  // Also written to the servers file.
  let saved: Vec<ServerRecord> = json::from_str(&std::fs::read_to_string(servers_file).unwrap()).unwrap();
  assert_eq!(&saved, &records);
}

/// A render server that can't be reached is recorded as unreachable with the reason, and a job sent to it gets
/// 502 with the error replying to the job packet.
#[test]
fn down_server_is_recorded() {
  let (client, _) = farm_hub("down", free_port()); // Nothing listens there.
  let record = servers(&client).remove(0);
  assert!(!record.reachable);
  assert_eq!(record.last_seen, None);
  assert!(record.last_error.unwrap().contains("can't reach render-1"));

  let response = client.post("/servers/render-1/jobs").remote(LAPTOP).json(&job_data("frame-1", "abc")).dispatch();
  assert_eq!(response.status(), Status::BadGateway);
  assert_eq!(error_of(response).header.reply_to, Some(7));
}

/// An error packet from the render server comes back to the device with its status and the server's name in
/// front of the reason, and the server still counts as reachable.
#[test]
fn server_errors_come_back() {
  let (client, _) = farm_hub("errors", fake_render_server());
  let response = client.get("/servers/render-1/jobs/nope").remote(LAPTOP).dispatch();

  assert_eq!(response.status(), Status::NotFound);
  assert_eq!(error_of(response).reason, "render-1: no job called \"nope\"");
  assert!(servers(&client)[0].reachable); // An error packet is still an answer.
}

/// Requests the hub can turn down on its own never reach a render server: an unknown device (404), a job name
/// that isn't a plain name (400), and a packet of the wrong kind (400).
#[test]
fn bad_requests_stay_at_the_hub() {
  let (client, _) = farm_hub("bad", free_port());

  let response = client.post("/servers/render-9/jobs").remote(LAPTOP).json(&job_data("frame-1", "abc")).dispatch();
  assert_eq!(response.status(), Status::NotFound);
  assert!(error_of(response).reason.contains("no device called \"render-9\""));

  let response = client.post("/servers/render-1/jobs").remote(LAPTOP).json(&job_data("a b", "abc")).dispatch();
  assert_eq!(response.status(), Status::BadRequest);
  assert_eq!(client.get("/servers/render-1/jobs/..").remote(LAPTOP).dispatch().status(), Status::BadRequest);

  let mut wrong_kind = job_data("frame-1", "abc");
  wrong_kind.header.kind = "run_job".into();
  let response = client.post("/servers/render-1/jobs").remote(LAPTOP).json(&wrong_kind).dispatch();
  assert_eq!(response.status(), Status::BadRequest);
}

/// The server routes need a request from inside the tunnel; from the LAN, listing servers, sending a job and
/// removing one all get 403.
#[test]
fn outside_the_tunnel_cant_reach_servers() {
  let (client, _) = farm_hub("outside", fake_render_server());

  assert_eq!(client.get("/servers").remote(LAN).dispatch().status(), Status::Forbidden);
  let response = client.post("/servers/render-1/jobs").remote(LAN).json(&job_data("frame-1", "abc")).dispatch();
  assert_eq!(response.status(), Status::Forbidden);
  assert_eq!(client.delete("/servers/render-1/jobs/frame-1").remote(LAN).dispatch().status(), Status::Forbidden);
}
