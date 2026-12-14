use std::time::{SystemTime, UNIX_EPOCH};

use rocket::State;
use rocket::http::Status;

use crate::devices::registry::Devices;
use crate::devices::wg_link;
use crate::network_objects::device_packets::{AddDevice, Device, DeviceAdded, DeviceList, DeviceRemoved};
use crate::network_objects::error_packet::ErrorPacket;
use crate::network_objects::json_message::JsonMessage;
use crate::network_objects::packet_header::PacketHeader;
use crate::receiver::config::HubConfig;
use crate::receiver::reply::Reply;
use crate::receiver::routes::{Failed, NextId};
use crate::receiver::wg_peer::WgPeer;

pub fn header(kind: &str, config: &HubConfig, ids: &NextId, reply_to: Option<u64>) -> PacketHeader {
  PacketHeader { kind: kind.into(), sender: config.hub_name.clone(), id: ids.take(), reply_to }
}

pub fn fail(config: &HubConfig, ids: &NextId, status: Status, reply_to: Option<u64>, reason: String) -> Failed {
  (status, Reply::new(ErrorPacket::new(&config.hub_name, ids.take(), reply_to, status.code, reason)))
}

// AddDevice in -> the hub adds the server as a peer of its wg0, writes it down
// -> DeviceAdded out, with the hub's public key and endpoint for the server's wg0
#[post("/devices", data = "<text>")]
pub async fn add_device(peer: WgPeer, text: String, config: &State<HubConfig>, ids: &State<NextId>,
  devices: &State<Devices>) -> Result<Reply<DeviceAdded>, Failed> {
  let bad = |status: Status, reply_to: Option<u64>, reason: String| fail(config, ids, status, reply_to, reason);

  let packet = AddDevice::import_json(&text).map_err(|e| bad(Status::BadRequest, None, e.to_string()))?;
  let id = packet.header.id;
  if packet.header.kind != "add_device" {
    let reason = format!("/devices takes kind \"add_device\", got {:?}", packet.header.kind);
    return Err(bad(Status::BadRequest, Some(id), reason));
  }
  packet.check().map_err(|reason| bad(Status::BadRequest, Some(id), reason))?;
  info!("add_device {} at {} from {} ({})", packet.name, packet.endpoint, packet.header.sender, peer.0);

  let added = |device: Device| {
    let header = header("device_added", config, ids, Some(id));
    Reply::new(DeviceAdded { header, device, hub_endpoint: config.hub_endpoint.clone() })
  };

  let mut registry = devices.0.lock().await;

  // the same server again (script run twice): same answer, nothing new
  if let Some(known) = registry.find(&packet.name) {
    if known.public_key == packet.public_key && known.endpoint == packet.endpoint {
      return Ok(added(known.clone()));
    }
    let reason = format!("{} is already a device with another key or endpoint, DELETE /devices/{} first",
      packet.name, packet.name);
    return Err(bad(Status::Conflict, Some(id), reason));
  }
  if let Some(other) = registry.devices.iter().find(|d| d.public_key == packet.public_key) {
    return Err(bad(Status::Conflict, Some(id), format!("that key already belongs to {}", other.name)));
  }

  let n = registry.free_id().ok_or_else(|| bad(Status::ServiceUnavailable, Some(id), "all 253 addresses are taken".into()))?;
  let mut device = Device {
    name: packet.name,
    id: n,
    public_key: packet.public_key,
    endpoint: packet.endpoint,
    address: config.server_net.host(n),
    hub_address: config.server_net.host(1),
    hub_public_key: String::new(), // hub-link says what it is
    added: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
  };
  device.hub_public_key = wg_link::add(&config.link_command, &device).await
    .map_err(|e| bad(Status::InternalServerError, Some(id), e))?;

  registry.devices.push(device.clone());
  if let Err(e) = registry.save() {
    // not written down -> take it off wg0 too
    registry.devices.pop();
    let _ = wg_link::remove(&config.link_command, &device).await;
    return Err(bad(Status::InternalServerError, Some(id), format!("couldn't save the device list: {e}")));
  }
  info!("{} is a peer now, {}", device.name, device.address);

  Ok(added(device))
}

#[get("/devices")]
pub async fn list_devices(_peer: WgPeer, config: &State<HubConfig>, ids: &State<NextId>,
  devices: &State<Devices>) -> Reply<DeviceList> {
  let devices = devices.0.lock().await.devices.clone();
  Reply::new(DeviceList { header: header("device_list", config, ids, None), devices })
}

// drops the server from the hub's wg0 and forgets it. the server keeps its wg0 until it's removed there
#[delete("/devices/<name>")]
pub async fn remove_device(_peer: WgPeer, name: &str, config: &State<HubConfig>, ids: &State<NextId>,
  devices: &State<Devices>) -> Result<Reply<DeviceRemoved>, Failed> {
  let mut registry = devices.0.lock().await;
  let Some(index) = registry.devices.iter().position(|d| d.name == name) else {
    return Err(fail(config, ids, Status::NotFound, None, format!("no device called {name:?}")));
  };

  let device = registry.devices[index].clone();
  wg_link::remove(&config.link_command, &device).await
    .map_err(|e| fail(config, ids, Status::InternalServerError, None, e))?;
  registry.devices.remove(index);
  registry.save()
    .map_err(|e| fail(config, ids, Status::InternalServerError, None, format!("couldn't save the device list: {e}")))?;
  info!("removed {} ({})", device.name, device.address);

  Ok(Reply::new(DeviceRemoved { header: header("device_removed", config, ids, None), device }))
}
