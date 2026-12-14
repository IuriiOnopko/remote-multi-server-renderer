use std::net::IpAddr;

use rocket::http::{Header, Status};
use rocket::local::blocking::{Client, LocalResponse};

use crate::network_objects::error_packet::ErrorPacket;
use crate::network_objects::json_message::JsonMessage;
use crate::network_objects::packet_header::PacketHeader;
use crate::network_objects::test_packet::{TestPacket, TestReply};
use crate::receiver::config::Subnet;

const LAPTOP: &str = "tcp:10.8.0.2:51000"; // A device inside the WireGuard tunnel.
const LAN: &str = "tcp:192.168.1.50:51000"; // On the same Wi-Fi as the Pi, but outside the tunnel.

/// The hub with the configuration it ran with on the Pi: its name and the WireGuard subnet it accepts.
fn pi_hub() -> Client {
  let figment = rocket::Config::figment()
    .merge(("hub_name", "pi-hub"))
    .merge(("wg_subnet", "10.8.0.0/24"));
  Client::tracked(crate::hub(figment)).unwrap()
}

/// A test packet from the laptop, with packet id 7 and the given kind.
fn test_packet(kind: &str) -> TestPacket {
  let header = PacketHeader { kind: kind.into(), sender: "laptop".into(), id: 7, reply_to: None };
  TestPacket { header, text: "hello hub".into() }
}

/// Parses the error packet the hub sends back when a request fails.
fn error_of(response: LocalResponse) -> ErrorPacket {
  ErrorPacket::import_json(&response.into_string().unwrap()).unwrap()
}

/// A test packet from inside the tunnel gets a test_reply: the hub's own header with a packet id of its own and
/// `reply_to` pointing at the request, the text echoed with its length, and the address the request came from.
#[test]
fn test_message_gets_a_reply() {
  let client = pi_hub();
  let response = client.post("/test").remote(LAPTOP).json(&test_packet("test")).dispatch();

  assert_eq!(response.status(), Status::Ok);
  assert_eq!(response.headers().get_one("X-Packet-Kind"), Some("test_reply"));
  assert_eq!(response.headers().get_one("X-Packet-Id"), Some("1"));

  let reply = TestReply::import_json(&response.into_string().unwrap()).unwrap();
  assert_eq!(reply.header, PacketHeader {
    kind: "test_reply".into(),
    sender: "pi-hub".into(),
    id: 1,
    reply_to: Some(7),
  });
  assert_eq!(reply.echo, "hello hub");
  assert_eq!(reply.length, 9);
  assert_eq!(reply.peer, "10.8.0.2");
}

/// A request from outside the WireGuard subnet is refused with 403 and an error packet.
#[test]
fn outside_the_tunnel_is_refused() {
  let client = pi_hub();
  let response = client.post("/test").remote(LAN).json(&test_packet("test")).dispatch();

  assert_eq!(response.status(), Status::Forbidden);
  assert_eq!(response.headers().get_one("X-Packet-Kind"), Some("error"));
  assert_eq!(error_of(response).status, 403);
}

/// A forged `X-Real-IP` header can't get a request from outside the tunnel accepted: the guard only trusts the
/// connection's own address.
#[test]
fn made_up_x_real_ip_is_refused() {
  let client = pi_hub();
  let response = client.post("/test")
    .remote(LAN)
    .header(Header::new("X-Real-IP", "10.8.0.2"))
    .json(&test_packet("test"))
    .dispatch();

  assert_eq!(response.status(), Status::Forbidden);
}

/// A body that doesn't parse as the expected packet gets a 400 whose error says what's wrong. With no readable
/// packet id, `reply_to` stays empty.
#[test]
fn bad_json_says_why() {
  let client = pi_hub();
  let response = client.post("/test").remote(LAPTOP).body(r#"{"header": {"kind": "test"}}"#).dispatch();

  assert_eq!(response.status(), Status::BadRequest);
  let error = error_of(response);
  assert_eq!(error.header.reply_to, None);
  assert!(error.reason.contains("missing field"), "{}", error.reason);
}

/// A well-formed packet of the wrong kind for the route is refused with 400, and the error still replies to the
/// packet's id.
#[test]
fn wrong_kind_is_refused() {
  let client = pi_hub();
  let response = client.post("/test").remote(LAPTOP).json(&test_packet("render")).dispatch();

  assert_eq!(response.status(), Status::BadRequest);
  assert_eq!(error_of(response).header.reply_to, Some(7));
}

/// An unknown route gets a 404 that is still an error packet, so a client only ever has to parse packets.
#[test]
fn unknown_route_gets_an_error_packet() {
  let client = pi_hub();
  let response = client.get("/nope").remote(LAPTOP).dispatch();

  assert_eq!(response.status(), Status::NotFound);
  assert_eq!(error_of(response).status, 404);
}

/// `/ping` answers in plain text with the hub's name and the caller's tunnel address.
#[test]
fn ping() {
  let client = pi_hub();
  let response = client.get("/ping").remote(LAPTOP).dispatch();

  assert_eq!(response.into_string().unwrap(), "pi-hub is up, you are 10.8.0.2\n");
}

/// `Subnet` parsing and matching: addresses inside and outside 10.8.0.0/24, an IPv4-mapped IPv6 address, the
/// whole internet as /0, the n-th host of a subnet, and a prefix that is too long or missing.
#[test]
fn subnet() {
  let ip = |s: &str| s.parse::<IpAddr>().unwrap();
  let wg = Subnet::try_from("10.8.0.0/24".to_string()).unwrap();

  assert!(wg.contains(ip("10.8.0.1")));
  assert!(wg.contains(ip("10.8.0.255")));
  assert!(wg.contains(ip("::ffff:10.8.0.2")));
  assert!(!wg.contains(ip("10.8.1.2")));
  assert!(!wg.contains(ip("192.168.1.50")));
  assert!(Subnet::try_from("0.0.0.0/0".to_string()).unwrap().contains(ip("8.8.8.8")));
  assert_eq!(Subnet::try_from("10.21.0.0/24".to_string()).unwrap().host(7).to_string(), "10.21.0.7");
  assert!(Subnet::try_from("10.8.0.0/33".to_string()).is_err());
  assert!(Subnet::try_from("10.8.0.0".to_string()).is_err());
}
