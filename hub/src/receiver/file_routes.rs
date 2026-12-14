use rocket::State;
use rocket::data::{Data, Limits, ToByteUnit};
use rocket::http::Status;

use crate::devices::registry::Devices;
use crate::network_objects::file_broadcast::{Delivery, FileBroadcast};
use crate::network_objects::file_packets::{FileList, FileReport, PacketId, check_file, checksum};
use crate::receiver::config::HubConfig;
use crate::receiver::device_routes::{fail, header};
use crate::receiver::reply::Reply;
use crate::receiver::routes::{Failed, NextId};
use crate::receiver::server_routes::{call_failed, device};
use crate::receiver::wg_peer::WgPeer;
use crate::servers::farm::Farm;

// your devices pass files on to a render server through the hub: models, textures, .blend files.
// the hub takes all of a file first, sends it on over wg0, and checks the server got every byte

// the server's report with the hub's header, as the answer to your packet
fn pass_on(report: FileReport, config: &HubConfig, ids: &NextId, reply_to: Option<u64>) -> Reply<FileReport> {
  let header = header(&report.header.kind, config, ids, reply_to);
  Reply::new(FileReport { header, ..report })
}

// a file's plain bytes in (X-Packet-Id says which packet) -> the server keeps it -> its FileReport
// (file_stored) out. that answer means it's all there and a render can use it: the hub has checked
// the server's checksum against its own. it's in servers_file from then on too
#[put("/servers/<name>/files/<file>", data = "<data>")]
pub async fn send_file(peer: WgPeer, name: &str, file: &str, id: PacketId, data: Data<'_>, limits: &Limits,
  config: &State<HubConfig>, ids: &State<NextId>, devices: &State<Devices>, farm: &State<Farm>)
  -> Result<Reply<FileReport>, Failed> {
  let bad = |status: Status, reason: String| fail(config, ids, status, id.0, reason);
  check_file(file).map_err(|reason| bad(Status::BadRequest, reason))?;
  let device = device(devices, name).await
    .ok_or_else(|| bad(Status::NotFound, format!("no device called {name:?}")))?;

  let limit = limits.get("file").unwrap_or(128.mebibytes());
  let bytes = data.open(limit).into_bytes().await
    .map_err(|e| bad(Status::BadRequest, format!("couldn't read {file}: {e}")))?;
  if !bytes.is_complete() {
    return Err(bad(Status::PayloadTooLarge, format!("{file} is over the {limit} file limit")));
  }
  let bytes = bytes.into_inner();
  let sum = checksum(&bytes);
  info!("file {file} ({} bytes) for {name} from {}", bytes.len(), peer.0);

  let report = farm.put_file(&device, file, ids.take(), bytes).await.map_err(|e| call_failed(config, ids, id.0, e))?;
  if report.file.checksum.as_deref() != Some(sum.as_str()) {
    let got = report.file.checksum.unwrap_or_default();
    return Err(bad(Status::BadGateway, format!("{name} got {file} wrong: checksum {got}, the hub sent {sum}")));
  }
  Ok(pass_on(report, config, ids, id.0))
}

// the same, once, for every render server: the hub passes the bytes on to all of them together
// -> FileBroadcast (file_broadcast) out, how each one took it. one that can't be reached or got it
// wrong has a reason there and doesn't stop the rest. a scene or patch your device's render needs
// goes up once like this, not once per server
#[put("/servers/files/<file>", data = "<data>")]
pub async fn send_file_to_all(peer: WgPeer, file: &str, id: PacketId, data: Data<'_>, limits: &Limits,
  config: &State<HubConfig>, ids: &State<NextId>, devices: &State<Devices>, farm: &State<Farm>)
  -> Result<Reply<FileBroadcast>, Failed> {
  let bad = |status: Status, reason: String| fail(config, ids, status, id.0, reason);
  check_file(file).map_err(|reason| bad(Status::BadRequest, reason))?;

  let limit = limits.get("file").unwrap_or(128.mebibytes());
  let bytes = data.open(limit).into_bytes().await
    .map_err(|e| bad(Status::BadRequest, format!("couldn't read {file}: {e}")))?;
  if !bytes.is_complete() {
    return Err(bad(Status::PayloadTooLarge, format!("{file} is over the {limit} file limit")));
  }
  let bytes = bytes.into_inner();
  let sum = checksum(&bytes);
  let devices = devices.0.lock().await.devices.clone();
  info!("file {file} ({} bytes) for all {} servers from {}", bytes.len(), devices.len(), peer.0);

  // all of them at once, like GET /servers asks them
  let sends: Vec<_> = devices.iter().map(|device| {
    let (farm, device, file, bytes, id) = (farm.inner().clone(), device.clone(), file.to_string(), bytes.clone(), ids.take());
    rocket::tokio::spawn(async move { farm.put_file(&device, &file, id, bytes).await })
  }).collect();
  let mut servers = Vec::new();
  for (device, send) in devices.iter().zip(sends) {
    let server = device.name.clone();
    servers.push(match send.await {
      Ok(Ok(report)) if report.file.checksum.as_deref() == Some(sum.as_str()) => Delivery { server, file: Some(report.file), reason: None },
      Ok(Ok(report)) => {
        let got = report.file.checksum.clone().unwrap_or_default();
        let reason = format!("{server} got {file} wrong: checksum {got}, the hub sent {sum}");
        Delivery { server, file: Some(report.file), reason: Some(reason) }
      }
      Ok(Err(e)) => Delivery { server, file: None, reason: Some(e.reason) },
      Err(e) => Delivery { server, file: None, reason: Some(e.to_string()) },
    });
  }
  let header = header("file_broadcast", config, ids, id.0);
  Ok(Reply::new(FileBroadcast { header, file: file.to_string(), bytes: bytes.len() as u64, checksum: sum, servers }))
}

// which files that server has, the ones still coming with ready false
#[get("/servers/<name>/files")]
pub async fn list_files(_peer: WgPeer, name: &str, config: &State<HubConfig>, ids: &State<NextId>,
  devices: &State<Devices>, farm: &State<Farm>) -> Result<Reply<FileList>, Failed> {
  let device = device(devices, name).await
    .ok_or_else(|| fail(config, ids, Status::NotFound, None, format!("no device called {name:?}")))?;
  let list = farm.files(&device).await.map_err(|e| call_failed(config, ids, None, e))?;
  Ok(Reply::new(FileList { header: header("file_list", config, ids, None), ..list }))
}

// the server deletes it
#[delete("/servers/<name>/files/<file>")]
pub async fn remove_file(_peer: WgPeer, name: &str, file: &str, config: &State<HubConfig>, ids: &State<NextId>,
  devices: &State<Devices>, farm: &State<Farm>) -> Result<Reply<FileReport>, Failed> {
  check_file(file).map_err(|reason| fail(config, ids, Status::BadRequest, None, reason))?;
  let device = device(devices, name).await
    .ok_or_else(|| fail(config, ids, Status::NotFound, None, format!("no device called {name:?}")))?;
  let report = farm.remove_file(&device, file).await.map_err(|e| call_failed(config, ids, None, e))?;
  info!("removed file {file} on {name}");
  Ok(pass_on(report, config, ids, None))
}
