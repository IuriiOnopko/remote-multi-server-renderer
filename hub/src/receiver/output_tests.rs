use rocket::http::{Header, Status};
use rocket::serde::json::{self, Json};

use crate::network_objects::error_packet::ErrorPacket;
use crate::network_objects::file_packets::checksum;
use crate::network_objects::job_output::JobOutput;
use crate::network_objects::server_list::ServerRecord;
use crate::receiver::server_tests::{LAN, LAPTOP, error_of, fake_server, farm_hub, free_port};

const PIXELS: &[u8] = &[255, 0, 0, 0, 255, 0, 0, 0, 255]; // Three pixels, as rgb bytes.

/// A stand-in render server for outputs: `frame-1` is done, `garbled` comes back with bytes that don't match
/// their checksum, and any other job is still running.
#[derive(Responder)]
enum FakeOutput {
  Done(JobOutput),
  Garbled(Vec<u8>, Header<'static>),
  Refused((Status, Json<ErrorPacket>)),
}

/// Answers `GET /jobs/<name>/output` for the fake jobs described on `FakeOutput`.
#[get("/jobs/<name>/output")]
fn fake_output(name: &str) -> FakeOutput {
  match name {
    "frame-1" => FakeOutput::Done(JobOutput::new(PIXELS.to_vec(), 1)),
    "garbled" => FakeOutput::Garbled(PIXELS.to_vec(), Header::new("X-Checksum", checksum(b"not what was sent"))),
    _ => FakeOutput::Refused((Status::Conflict, Json(ErrorPacket::new("fake-render", 1, None, 409, format!("{name} is running"))))),
  }
}

/// A finished job's output comes back through the hub byte for byte, as `application/octet-stream` with the
/// server's checksum and a packet id of the hub's own, and the hub records that it heard from the server.
#[test]
fn output_comes_back_whole() {
  let (client, servers_file) = farm_hub("output", fake_server(routes![fake_output]));
  let response = client.get("/servers/render-1/jobs/frame-1/output").remote(LAPTOP).dispatch();

  assert_eq!(response.status(), Status::Ok);
  assert_eq!(response.headers().get_one("X-Packet-Kind"), Some("job_output"));
  assert_eq!(response.headers().get_one("X-Checksum"), Some(checksum(PIXELS).as_str()));
  assert_eq!(response.headers().get_one("Content-Type"), Some("application/octet-stream"));
  assert!(response.headers().get_one("X-Packet-Id").is_some()); // The hub's own packet id.
  assert_eq!(response.into_bytes().unwrap(), PIXELS);

  // The hub recorded that it heard from the server.
  let saved: Vec<ServerRecord> = json::from_str(&std::fs::read_to_string(servers_file).unwrap()).unwrap();
  assert!(saved[0].reachable);
}

/// Output whose bytes don't match the server's `X-Checksum` is refused with 502 instead of being passed on.
#[test]
fn garbled_output_is_refused() {
  let (client, _) = farm_hub("output-garbled", fake_server(routes![fake_output]));
  let response = client.get("/servers/render-1/jobs/garbled/output").remote(LAPTOP).dispatch();
  assert_eq!(response.status(), Status::BadGateway);
  assert!(error_of(response).reason.contains("checksum"));
}

/// When the render server refuses (the job is still running), its status and reason come back to the device
/// unchanged.
#[test]
fn servers_refusal_comes_back() {
  let (client, _) = farm_hub("output-running", fake_server(routes![fake_output]));
  let response = client.get("/servers/render-1/jobs/running/output").remote(LAPTOP).dispatch();
  assert_eq!(response.status(), Status::Conflict);
  assert!(error_of(response).reason.contains("running is running"));
}

/// Output requests the hub answers on its own: an unreachable server (502), an unknown device (404), a job name
/// that isn't a plain name (400), and a request from outside the tunnel (403).
#[test]
fn bad_asks_for_output() {
  let (client, _) = farm_hub("output-bad", free_port()); // Nothing listens there.
  let get = |path: &str, remote: &'static str| client.get(path.to_string()).remote(remote).dispatch().status();
  assert_eq!(get("/servers/render-1/jobs/frame-1/output", LAPTOP), Status::BadGateway);
  assert_eq!(get("/servers/render-9/jobs/frame-1/output", LAPTOP), Status::NotFound);
  assert_eq!(get("/servers/render-1/jobs/frame.1/output", LAPTOP), Status::BadRequest);
  assert_eq!(get("/servers/render-1/jobs/frame-1/output", LAN), Status::Forbidden);
}
