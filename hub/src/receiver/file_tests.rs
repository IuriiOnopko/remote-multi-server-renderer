use std::path::PathBuf;

use rocket::http::{Header, Status};
use rocket::local::blocking::{Client, LocalResponse};
use rocket::serde::json::{self, Json};

use crate::network_objects::device_packets::Device;
use crate::network_objects::file_broadcast::FileBroadcast;
use crate::network_objects::file_packets::{FileList, FileReport, PacketId, StoredFile, checksum};
use crate::network_objects::json_message::JsonMessage;
use crate::network_objects::server_list::ServerRecord;
use crate::receiver::server_tests::{LAN, LAPTOP, error_of, fake_header, fake_server, fake_status, farm_figment, farm_hub, free_port};

// A stand-in render server for files. It keeps nothing but answers like the real one, and it puts the
// X-Packet-Id it received into `stored`, so the tests can see that the hub sent one.

/// The report for a file the fake server took: ready, with its checksum, and the packet id as `stored`.
fn stored(name: &str, bytes: &[u8], id: Option<u64>) -> StoredFile {
  StoredFile { name: name.into(), bytes: bytes.len() as u64, stored: id.unwrap_or(0), checksum: Some(checksum(bytes)), ready: true }
}

/// Keeps nothing and reports the file as stored, except `garbled.obj`, whose reported checksum is wrong on
/// purpose.
#[put("/files/<name>", data = "<bytes>")]
fn fake_put(name: &str, id: PacketId, bytes: Vec<u8>) -> Json<FileReport> {
  let mut file = stored(name, &bytes, id.0);
  if name == "garbled.obj" {
    file.checksum = Some(checksum(b"not what was sent"));
  }
  Json(FileReport { header: fake_header("file_stored", id.0), server: "fake-render".into(), file })
}

/// Reports two files: `table.blend` still arriving (not ready) and `vase.obj` ready.
#[get("/files")]
fn fake_list() -> Json<FileList> {
  let coming = StoredFile { name: "table.blend".into(), bytes: 10, stored: 1, checksum: None, ready: false };
  Json(FileList { header: fake_header("file_list", None), server: "fake-render".into(), files: vec![coming, stored("vase.obj", b"v 0 0 0", None)] })
}

/// Reports the file as removed.
#[delete("/files/<name>")]
fn fake_remove(name: &str) -> Json<FileReport> {
  Json(FileReport { header: fake_header("file_removed", None), server: "fake-render".into(), file: stored(name, b"v 0 0 0", None) })
}

/// Starts the fake render server with its status and file routes and returns its port.
fn fake_file_server() -> u16 {
  fake_server(routes![fake_status, fake_put, fake_list, fake_remove])
}

/// A device's upload of a file to one render server: the plain bytes in the body, packet id 7 in `X-Packet-Id`.
fn put<'c>(client: &'c Client, server: &str, file: &str, bytes: &[u8]) -> LocalResponse<'c> {
  client.put(format!("/servers/{server}/files/{file}")).remote(LAPTOP).header(Header::new("X-Packet-Id", "7")).body(bytes).dispatch()
}

/// The files the hub has recorded for render-1, read from the servers file.
fn files_in(servers_file: &std::path::Path) -> Vec<StoredFile> {
  let mut saved: Vec<ServerRecord> = json::from_str(&std::fs::read_to_string(servers_file).unwrap()).unwrap();
  saved.remove(0).info.unwrap().files
}

/// A file uploaded for render-1 reaches the server and comes back as file_stored and ready, with the right
/// checksum and the hub's packet id, and the hub records it in the servers file. Listing and removing files go
/// through too, and the record follows each change.
#[test]
fn file_goes_through_and_is_ready() {
  let (client, servers_file) = farm_hub("file", fake_file_server());
  client.get("/servers").remote(LAPTOP).dispatch(); // A status first: it creates the record the files go in.

  let response = put(&client, "render-1", "vase.obj", b"v 0 0 0");
  assert_eq!(response.status(), Status::Ok);
  assert_eq!(response.headers().get_one("X-Packet-Kind"), Some("file_stored"));
  let report = FileReport::import_json(&response.into_string().unwrap()).unwrap();
  assert_eq!((report.header.sender.as_str(), report.header.reply_to), ("pi-hub", Some(7))); // The hub's header on the way back.
  assert_eq!(report.server, "fake-render");
  assert!(report.file.ready);
  assert_eq!(report.file.checksum, Some(checksum(b"v 0 0 0")));
  assert!(report.file.stored > 0); // The hub sent its own packet id along.
  assert_eq!(files_in(&servers_file), [report.file.clone()]); // The hub records that it's there and ready.

  let response = client.get("/servers/render-1/files").remote(LAPTOP).dispatch();
  assert_eq!(response.headers().get_one("X-Packet-Kind"), Some("file_list"));
  let list = FileList::import_json(&response.into_string().unwrap()).unwrap();
  assert_eq!(list.header.sender, "pi-hub");
  assert_eq!(list.files.iter().map(|f| (f.name.as_str(), f.ready)).collect::<Vec<_>>(), [("table.blend", false), ("vase.obj", true)]);
  assert_eq!(files_in(&servers_file), list.files);

  let response = client.delete("/servers/render-1/files/vase.obj").remote(LAPTOP).dispatch();
  assert_eq!(response.headers().get_one("X-Packet-Kind"), Some("file_removed"));
  assert_eq!(files_in(&servers_file).iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["table.blend"]);
}

/// If the server's checksum for an uploaded file doesn't match what the hub sent, the device gets 502 naming
/// the server and the file.
#[test]
fn garbled_file_is_a_bad_gateway() {
  let (client, _) = farm_hub("file-garbled", fake_file_server());
  let response = put(&client, "render-1", "garbled.obj", b"v 0 0 0");
  assert_eq!(response.status(), Status::BadGateway);
  let error = error_of(response);
  assert_eq!(error.header.reply_to, Some(7));
  assert!(error.reason.contains("render-1 got garbled.obj wrong: checksum"), "{}", error.reason);
}

/// Uploads the hub can turn down on its own never reach a server: a file over the size limit (413), a hidden
/// name (400) and an unknown device (404). An unreachable server gives 502, and requests from outside the
/// tunnel get 403.
#[test]
fn bad_files_stay_at_the_hub() {
  let (figment, _) = farm_figment("file-bad", free_port()); // Nothing listens there.
  let client = Client::tracked(crate::hub(figment.merge(("limits.file", 4)))).unwrap();

  let response = put(&client, "render-1", "vase.obj", b"v 0 0 0");
  assert_eq!(response.status(), Status::PayloadTooLarge);
  assert_eq!(error_of(response).header.reply_to, Some(7));
  assert_eq!(put(&client, "render-1", ".hidden", b"v").status(), Status::BadRequest);
  assert_eq!(put(&client, "render-9", "vase.obj", b"v").status(), Status::NotFound);

  let response = put(&client, "render-1", "vase.obj", b"v");
  assert_eq!(response.status(), Status::BadGateway);
  assert!(error_of(response).reason.contains("can't reach render-1"));

  let response = client.put("/servers/render-1/files/vase.obj").remote(LAN).body("v").dispatch();
  assert_eq!(response.status(), Status::Forbidden);
  assert_eq!(client.get("/servers/render-1/files").remote(LAN).dispatch().status(), Status::Forbidden);
}

// ---- PUT /servers/files/<file>: one upload for every render server at once. ----

/// A hub with two devices, render-1 and render-2, that both reach the same fake render server at `server_port`.
fn two_server_hub(test: &str, server_port: u16) -> (Client, PathBuf) {
  let (figment, servers_file) = farm_figment(test, server_port);
  let devices_file: PathBuf = figment.extract_inner("devices_file").unwrap();
  let mut devices: Vec<Device> = json::from_str(&std::fs::read_to_string(&devices_file).unwrap()).unwrap();
  devices.push(Device { name: "render-2".into(), id: 3, ..devices[0].clone() });
  std::fs::write(&devices_file, json::to_string(&devices).unwrap()).unwrap();
  (Client::tracked(crate::hub(figment)).unwrap(), servers_file)
}

/// A device's upload of one file for every render server, with packet id 7.
fn put_to_all<'c>(client: &'c Client, file: &str, bytes: &[u8]) -> LocalResponse<'c> {
  client.put(format!("/servers/files/{file}")).remote(LAPTOP).header(Header::new("X-Packet-Id", "7")).body(bytes).dispatch()
}

/// Checks that the hub answered with a file_broadcast and parses it.
fn broadcast_of(response: LocalResponse) -> FileBroadcast {
  assert_eq!(response.status(), Status::Ok);
  assert_eq!(response.headers().get_one("X-Packet-Kind"), Some("file_broadcast"));
  FileBroadcast::import_json(&response.into_string().unwrap()).unwrap()
}

/// One upload reaches every render server: the answer lists each server in device order with its file report,
/// each server got the file under a packet id of its own, and the servers file records the file for each
/// server.
#[test]
fn one_file_goes_to_every_server() {
  let (client, servers_file) = two_server_hub("file-all", fake_file_server());
  client.get("/servers").remote(LAPTOP).dispatch(); // A status first: it creates the records the files go in.

  let sent = broadcast_of(put_to_all(&client, "vase.patch", b"v 0 0 0"));
  assert_eq!((sent.header.sender.as_str(), sent.header.reply_to), ("pi-hub", Some(7)));
  assert_eq!((sent.file.as_str(), sent.bytes, sent.checksum.as_str()), ("vase.patch", 7, checksum(b"v 0 0 0").as_str()));
  assert_eq!(sent.servers.iter().map(|d| (d.server.as_str(), d.reason.clone())).collect::<Vec<_>>(), [("render-1", None), ("render-2", None)]);
  let files: Vec<StoredFile> = sent.servers.iter().map(|d| d.file.clone().unwrap()).collect();
  assert!(files.iter().all(|f| f.ready && f.checksum == Some(checksum(b"v 0 0 0"))));
  assert_ne!(files[0].stored, files[1].stored); // A packet id of its own for each server.

  // The hub records that both have it. Records are looked up by name, because their order in the file
  // depends on which server's status answer came back first.
  let saved: Vec<ServerRecord> = json::from_str(&std::fs::read_to_string(&servers_file).unwrap()).unwrap();
  for (server, file) in ["render-1", "render-2"].into_iter().zip(&files) {
    let record = saved.iter().find(|r| r.name == server).unwrap_or_else(|| panic!("no record of {server}"));
    assert_eq!(record.info.as_ref().unwrap().files, [file.clone()], "{server}");
  }
}

/// A server that reports a wrong checksum gets a reason in its entry without stopping the others, and with
/// nothing listening the entry says the server can't be reached. The route also refuses files over the limit
/// (413), hidden names (400) and requests from outside the tunnel (403).
#[test]
fn a_server_that_gets_it_wrong_says_so_and_the_rest_go_on() {
  let (client, _) = two_server_hub("file-all-garbled", fake_file_server());
  let sent = broadcast_of(put_to_all(&client, "garbled.obj", b"v 0 0 0"));
  for (delivery, name) in sent.servers.iter().zip(["render-1", "render-2"]) {
    let reason = delivery.reason.clone().unwrap_or_default();
    assert!(reason.contains(&format!("{name} got garbled.obj wrong: checksum")), "{reason}");
  }

  let (figment, _) = farm_figment("file-all-bad", free_port()); // Nothing listens there.
  let client = Client::tracked(crate::hub(figment.merge(("limits.file", 4)))).unwrap();
  let sent = broadcast_of(put_to_all(&client, "vase.obj", b"v"));
  assert!(sent.servers[0].file.is_none());
  assert!(sent.servers[0].reason.as_ref().is_some_and(|r| r.contains("can't reach render-1")), "{:?}", sent.servers[0].reason);

  let response = put_to_all(&client, "vase.obj", b"v 0 0 0");
  assert_eq!(response.status(), Status::PayloadTooLarge);
  assert_eq!(error_of(response).header.reply_to, Some(7));
  assert_eq!(put_to_all(&client, ".hidden", b"v").status(), Status::BadRequest);
  assert_eq!(client.put("/servers/files/vase.obj").remote(LAN).body("v").dispatch().status(), Status::Forbidden);
}
