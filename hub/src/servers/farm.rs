use std::sync::{Arc, Mutex};

use rocket::fairing::AdHoc;

use crate::network_objects::device_packets::Device;
use crate::network_objects::file_packets::{FileList, FileReport, StoredFile};
use crate::network_objects::json_message::JsonMessage;
use crate::network_objects::server_list::ServerRecord;
use crate::network_objects::server_packets::{ServerInfo, ServerStatus};
use crate::receiver::config::HubConfig;
use crate::servers::client::{CallError, Client};
use crate::servers::records::Book;

// the hub's hold on the render servers. every call goes through here, so every answer (or the
// lack of one) ends up in servers_file. managed state, the poll loop has a clone of it
#[derive(Clone)]
pub struct Farm {
  client: Client,
  book: Arc<Mutex<Book>>, // a plain mutex, nothing waits while it's locked
}

impl Farm {
  pub fn new(client: Client, book: Book) -> Farm {
    Farm { client, book: Arc::new(Mutex::new(book)) }
  }

  // writes down how a call went: it answered (an error packet counts) or it couldn't be reached
  fn note<R>(&self, device: &Device, result: &Result<R, CallError>, info: Option<ServerInfo>) {
    let address = self.client.address(device);
    let mut book = self.book.lock().unwrap();
    match result {
      Err(e) if e.unreachable() => book.failed(device, address, e.reason.clone()),
      _ => book.answered(device, address, info),
    }
    if let Err(e) = book.save() {
      error!("couldn't save the server records: {e}");
    }
  }

  pub async fn get<R: JsonMessage>(&self, device: &Device, path: &str) -> Result<R, CallError> {
    let result = self.client.get(device, path).await;
    self.note(device, &result, None);
    result
  }

  pub async fn post<P: JsonMessage, R: JsonMessage>(&self, device: &Device, path: &str, packet: &P)
    -> Result<R, CallError> {
    let result = self.client.post(device, path, packet).await;
    self.note(device, &result, None);
    result
  }

  pub async fn delete<R: JsonMessage>(&self, device: &Device, path: &str) -> Result<R, CallError> {
    let result = self.client.delete(device, path).await;
    self.note(device, &result, None);
    result
  }

  // its files changed, they go in its record too
  fn note_files(&self, device: &Device, change: impl FnOnce(&mut Vec<StoredFile>)) {
    let mut book = self.book.lock().unwrap();
    book.files(&device.name, change);
    if let Err(e) = book.save() {
      error!("couldn't save the server records: {e}");
    }
  }

  // a file's bytes to one server. once it answers the file is all there and ready
  pub async fn put_file(&self, device: &Device, file: &str, id: u64, bytes: Vec<u8>) -> Result<FileReport, CallError> {
    let result = self.client.put_bytes::<FileReport>(device, &format!("/files/{file}"), id, bytes).await;
    self.note(device, &result, None);
    if let Ok(report) = &result {
      self.note_files(device, |files| {
        files.retain(|f| f.name != report.file.name);
        files.push(report.file.clone());
        files.sort_by(|a, b| a.name.cmp(&b.name));
      });
    }
    result
  }

  // every file one server has
  pub async fn files(&self, device: &Device) -> Result<FileList, CallError> {
    let result = self.get::<FileList>(device, "/files").await;
    if let Ok(list) = &result {
      self.note_files(device, |files| *files = list.files.clone());
    }
    result
  }

  pub async fn remove_file(&self, device: &Device, file: &str) -> Result<FileReport, CallError> {
    let result = self.delete::<FileReport>(device, &format!("/files/{file}")).await;
    if result.is_ok() {
      self.note_files(device, |files| files.retain(|f| f.name != file));
    }
    result
  }

  // a finished job's output from one server, and the checksum it sent with it
  pub async fn output(&self, device: &Device, job: &str) -> Result<(Vec<u8>, Option<String>), CallError> {
    let result = self.client.get_bytes(device, &format!("/jobs/{job}/output")).await;
    self.note(device, &result, None);
    result
  }

  // GET /status on one server, what it says about itself goes in its record
  pub async fn status(&self, device: &Device) -> Result<ServerInfo, CallError> {
    let result = self.client.get::<ServerStatus>(device, "/status").await.map(|status| status.info);
    self.note(device, &result, result.as_ref().ok().cloned());
    result
  }

  // every server's status at the same time, then their records in the devices' order
  pub async fn refresh(&self, devices: &[Device]) -> Vec<ServerRecord> {
    let asks: Vec<_> = devices.iter().map(|device| {
      let (farm, device) = (self.clone(), device.clone());
      rocket::tokio::spawn(async move { farm.status(&device).await })
    }).collect();
    for ask in asks {
      let _ = ask.await;
    }

    let mut book = self.book.lock().unwrap();
    book.keep_only(devices); // removed devices are forgotten here too
    if let Err(e) = book.save() {
      error!("couldn't save the server records: {e}");
    }
    devices.iter().filter_map(|d| book.find(&d.name).cloned()).collect()
  }
}

// loads servers_file at launch. it's only a record, so a broken one is started over, not a stop
pub fn fairing() -> AdHoc {
  AdHoc::try_on_ignite("servers", |rocket| async move {
    let Some((path, port)) = rocket.state::<HubConfig>().map(|c| (c.servers_file.clone(), c.server_port)) else {
      return Err(rocket);
    };
    let book = Book::load(&path).unwrap_or_else(|e| {
      warn!("starting the server records over: {e}");
      Book::empty(&path)
    });
    Ok(rocket.manage(Farm::new(Client::new(port), book)))
  })
}
