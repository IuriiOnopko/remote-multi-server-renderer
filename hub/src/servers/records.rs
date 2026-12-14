use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rocket::serde::json;

use crate::network_objects::device_packets::Device;
use crate::network_objects::server_list::ServerRecord;
use crate::network_objects::file_packets::StoredFile;
use crate::network_objects::server_packets::ServerInfo;

// what the hub last heard from each render server, kept in servers_file. only for looking at,
// reaching a server needs nothing from it (that's devices.json)
pub struct Book {
  path: PathBuf,
  pub records: Vec<ServerRecord>,
}

fn now() -> u64 {
  std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Book {
  pub fn empty(path: &Path) -> Book {
    Book { path: path.to_path_buf(), records: Vec::new() }
  }

  // no file yet -> nothing heard yet
  pub fn load(path: &Path) -> Result<Book, String> {
    let records = match fs::read_to_string(path) {
      Ok(text) => json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?,
      Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
      Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    Ok(Book { path: path.to_path_buf(), records })
  }

  // write a copy, then rename it over, so a crash never leaves half a file
  pub fn save(&self) -> io::Result<()> {
    let text = json::to_pretty_string(&self.records).map_err(io::Error::other)?;
    let tmp = self.path.with_extension("json.tmp");
    fs::write(&tmp, text + "\n")?;
    fs::rename(&tmp, &self.path)
  }

  // the device's record, a new one the first time
  fn record(&mut self, device: &Device, address: String) -> &mut ServerRecord {
    let index = match self.records.iter().position(|r| r.name == device.name) {
      Some(index) => index,
      None => {
        self.records.push(ServerRecord {
          name: device.name.clone(),
          address: address.clone(),
          reachable: false,
          last_seen: None,
          last_error: None,
          info: None,
        });
        self.records.len() - 1
      }
    };
    let record = &mut self.records[index];
    record.address = address;
    record
  }

  // it answered. info only comes with a status, anything else keeps the last one
  pub fn answered(&mut self, device: &Device, address: String, info: Option<ServerInfo>) {
    let record = self.record(device, address);
    record.reachable = true;
    record.last_seen = Some(now());
    record.last_error = None;
    if info.is_some() {
      record.info = info;
    }
  }

  pub fn failed(&mut self, device: &Device, address: String, reason: String) {
    let record = self.record(device, address);
    record.reachable = false;
    record.last_error = Some(reason);
  }

  // what it said about its files since its last status. nothing until there's been a status
  pub fn files(&mut self, name: &str, change: impl FnOnce(&mut Vec<StoredFile>)) {
    let info = self.records.iter_mut().find(|r| r.name == name).and_then(|r| r.info.as_mut());
    if let Some(info) = info {
      change(&mut info.files);
    }
  }

  // drops the records of removed devices
  pub fn keep_only(&mut self, devices: &[Device]) {
    self.records.retain(|r| devices.iter().any(|d| d.name == r.name));
  }

  pub fn find(&self, name: &str) -> Option<&ServerRecord> {
    self.records.iter().find(|r| r.name == name)
  }
}
