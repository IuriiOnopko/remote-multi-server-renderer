use std::path::PathBuf;

use rocket::http::Status;
use rocket::local::blocking::{Client, LocalResponse};

use crate::network_objects::device_packets::{AddDevice, DeviceAdded, DeviceList, DeviceRemoved};
use crate::network_objects::error_packet::ErrorPacket;
use crate::network_objects::json_message::JsonMessage;
use crate::network_objects::packet_header::PacketHeader;

const LAPTOP: &str = "tcp:10.8.0.2:51000"; // A device inside the WireGuard tunnel.
const LAN: &str = "tcp:192.168.1.50:51000"; // Outside the tunnel.

/// A stand-in for `hub-link` that changes nothing and prints a made-up hub key, so the tests never touch a real
/// wg0.
const FAKE_LINK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/deploy/fake-hub-link.sh");

/// A fresh devices file for each test, since the tests run in parallel.
fn devices_file(test: &str) -> PathBuf {
  let path = std::env::temp_dir().join(format!("hub-{}-{test}.json", std::process::id()));
  let _ = std::fs::remove_file(&path);
  path
}

/// A hub with a render-server network (10.21.0.0/24), a public endpoint, the given devices file, and
/// `link_command` in place of `hub-link`.
fn farm_hub(file: &PathBuf, link_command: &[&str]) -> Client {
  let figment = rocket::Config::figment()
    .merge(("hub_name", "pi-hub"))
    .merge(("wg_subnet", "10.8.0.0/24"))
    .merge(("server_net", "10.21.0.0/24"))
    .merge(("hub_endpoint", "198.51.100.1:51820"))
    .merge(("devices_file", file))
    .merge(("link_command", link_command));
  Client::tracked(crate::hub(figment)).unwrap()
}

/// A made-up WireGuard public key: the tag padded with `A` to 43 characters plus `=`, the length of a real key.
fn key(tag: &str) -> String {
  format!("{tag:A<43}=")
}

/// An AddDevice packet from the laptop with packet id 7.
fn add_device(name: &str, public_key: &str, endpoint: &str) -> AddDevice {
  let header = PacketHeader { kind: "add_device".into(), sender: "laptop".into(), id: 7, reply_to: None };
  AddDevice { header, name: name.into(), public_key: public_key.into(), endpoint: endpoint.into() }
}

/// Sends an AddDevice from inside the tunnel.
fn send<'c>(client: &'c Client, packet: &AddDevice) -> LocalResponse<'c> {
  client.post("/devices").remote(LAPTOP).json(packet).dispatch()
}

/// The hub's device list, asked for from inside the tunnel.
fn list(client: &Client) -> DeviceList {
  let response = client.get("/devices").remote(LAPTOP).dispatch();
  DeviceList::import_json(&response.into_string().unwrap()).unwrap()
}

/// Parses the error packet the hub sends back when a request fails.
fn error_of(response: LocalResponse) -> ErrorPacket {
  ErrorPacket::import_json(&response.into_string().unwrap()).unwrap()
}

/// AddDevice registers a render server: it gets the next free id and address on the render-server network
/// (10.21.0.2 for the first), the reply carries the hub's endpoint and public key so the server can set up its
/// side of the tunnel, and the device is saved to the devices file.
#[test]
fn add_device_makes_a_peer() {
  let file = devices_file("add");
  let client = farm_hub(&file, &[FAKE_LINK]);
  let response = send(&client, &add_device("render-1", &key("serverA"), "203.0.113.5:51820"));

  assert_eq!(response.status(), Status::Ok);
  assert_eq!(response.headers().get_one("X-Packet-Kind"), Some("device_added"));
  let added = DeviceAdded::import_json(&response.into_string().unwrap()).unwrap();
  assert_eq!(added.header.reply_to, Some(7));
  assert_eq!(added.hub_endpoint, "198.51.100.1:51820");

  let device = added.device;
  assert_eq!(device.name, "render-1");
  assert_eq!(device.id, 2);
  assert_eq!(device.address.to_string(), "10.21.0.2");
  assert_eq!(device.hub_address.to_string(), "10.21.0.1");
  assert_eq!(device.hub_public_key, format!("fakehubkey{:033}=", 0));
  assert_eq!(device.public_key, key("serverA"));
  assert_eq!(device.endpoint, "203.0.113.5:51820");

  // Saved to the devices file.
  assert!(std::fs::read_to_string(&file).unwrap().contains("\"render-1\""));
}

/// The same AddDevice sent twice (same name and key) gives back the same device instead of a second peer, and a
/// different device gets the next id and address.
#[test]
fn same_device_twice_is_one_peer() {
  let file = devices_file("twice");
  let client = farm_hub(&file, &[FAKE_LINK]);
  let packet = add_device("render-1", &key("serverA"), "203.0.113.5:51820");

  let first = DeviceAdded::import_json(&send(&client, &packet).into_string().unwrap()).unwrap();
  let again = DeviceAdded::import_json(&send(&client, &packet).into_string().unwrap()).unwrap();
  assert_eq!(first.device, again.device);

  let second = send(&client, &add_device("render-2", &key("serverB"), "203.0.113.6:51820"));
  let second = DeviceAdded::import_json(&second.into_string().unwrap()).unwrap();
  assert_eq!(second.device.id, 3);
  assert_eq!(second.device.address.to_string(), "10.21.0.3");

  assert_eq!(list(&client).devices.len(), 2);
}

/// A name or a public key that is already registered to another device is refused with 409, and the error says
/// how to remove the old device first.
#[test]
fn taken_name_or_key_is_refused() {
  let file = devices_file("taken");
  let client = farm_hub(&file, &[FAKE_LINK]);
  send(&client, &add_device("render-1", &key("serverA"), "203.0.113.5:51820"));

  let response = send(&client, &add_device("render-1", &key("serverB"), "203.0.113.5:51820"));
  assert_eq!(response.status(), Status::Conflict);
  assert!(error_of(response).reason.contains("DELETE /devices/render-1"));

  let response = send(&client, &add_device("render-9", &key("serverA"), "203.0.113.9:51820"));
  assert_eq!(response.status(), Status::Conflict);
  assert_eq!(list(&client).devices.len(), 1);
}

/// AddDevice packets that could break the WireGuard configuration are refused with 400 before anything changes:
/// a name with a space or a newline, a malformed key, an endpoint that is a host name instead of an IP, or one
/// without a port, and a packet of the wrong kind.
#[test]
fn bad_add_device_is_refused() {
  let file = devices_file("bad");
  let client = farm_hub(&file, &[FAKE_LINK]);
  let good_key = key("serverA");

  for packet in [
    add_device("render 1", &good_key, "203.0.113.5:51820"),           // A space in the name.
    add_device("render-1\n[Peer]", &good_key, "203.0.113.5:51820"),   // A newline, which would add a line to the WireGuard config.
    add_device("render-1", "not a key", "203.0.113.5:51820"),
    add_device("render-1", &good_key, "example.com:51820"),           // A host name, not an IP address.
    add_device("render-1", &good_key, "203.0.113.5"),                 // No port.
  ] {
    let response = send(&client, &packet);
    assert_eq!(response.status(), Status::BadRequest, "{packet:?}");
    assert_eq!(error_of(response).header.reply_to, Some(7));
  }

  let mut wrong_kind = add_device("render-1", &good_key, "203.0.113.5:51820");
  wrong_kind.header.kind = "test".into();
  assert_eq!(send(&client, &wrong_kind).status(), Status::BadRequest);
  assert!(list(&client).devices.is_empty());
}

/// Adding, listing and removing devices all need a request from inside the tunnel; from the LAN each one gets
/// 403.
#[test]
fn outside_the_tunnel_cant_add_or_list() {
  let file = devices_file("outside");
  let client = farm_hub(&file, &[FAKE_LINK]);
  let packet = add_device("render-1", &key("serverA"), "203.0.113.5:51820");

  assert_eq!(client.post("/devices").remote(LAN).json(&packet).dispatch().status(), Status::Forbidden);
  assert_eq!(client.get("/devices").remote(LAN).dispatch().status(), Status::Forbidden);
  assert_eq!(client.delete("/devices/render-1").remote(LAN).dispatch().status(), Status::Forbidden);
}

/// Devices are kept in the devices file, so a new hub started on the same file still knows them.
#[test]
fn devices_survive_a_restart() {
  let file = devices_file("restart");
  {
    let client = farm_hub(&file, &[FAKE_LINK]);
    send(&client, &add_device("render-1", &key("serverA"), "203.0.113.5:51820"));
  }
  let client = farm_hub(&file, &[FAKE_LINK]);
  let devices = list(&client).devices;
  assert_eq!(devices.len(), 1);
  assert_eq!(devices[0].name, "render-1");
}

/// Removing a device returns its record, removing it again gets 404, and the freed address (10.21.0.2) goes to
/// the next device added.
#[test]
fn remove_device_frees_the_address() {
  let file = devices_file("remove");
  let client = farm_hub(&file, &[FAKE_LINK]);
  send(&client, &add_device("render-1", &key("serverA"), "203.0.113.5:51820"));

  let response = client.delete("/devices/render-1").remote(LAPTOP).dispatch();
  assert_eq!(response.status(), Status::Ok);
  let removed = DeviceRemoved::import_json(&response.into_string().unwrap()).unwrap();
  assert_eq!(removed.device.address.to_string(), "10.21.0.2");
  assert!(list(&client).devices.is_empty());

  assert_eq!(client.delete("/devices/render-1").remote(LAPTOP).dispatch().status(), Status::NotFound);

  // 10.21.0.2 is free again.
  let again = send(&client, &add_device("render-2", &key("serverB"), "203.0.113.6:51820"));
  assert_eq!(DeviceAdded::import_json(&again.into_string().unwrap()).unwrap().device.id, 2);
}

/// If `hub-link` fails, AddDevice answers 500 with the command's failure and nothing is stored, not even an
/// empty devices file.
#[test]
fn failed_hub_link_stores_nothing() {
  let file = devices_file("failed");
  let client = farm_hub(&file, &["false"]); // A hub-link that always fails.
  let response = send(&client, &add_device("render-1", &key("serverA"), "203.0.113.5:51820"));

  assert_eq!(response.status(), Status::InternalServerError);
  assert!(error_of(response).reason.contains("false failed"));
  assert!(list(&client).devices.is_empty());
  assert!(!file.exists());
}
