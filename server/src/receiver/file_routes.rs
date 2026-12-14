use std::io;
use std::path::Path;

use rocket::State;
use rocket::data::{ByteUnit, Data, Limits, ToByteUnit};
use rocket::http::Status;
use rocket::tokio::fs::File;
use rocket::tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::files::store::Files;
use crate::network_objects::file_packets::{Checksum, FileList, FileReport, PacketId, StoredFile, check_file};
use crate::receiver::config::ServerConfig;
use crate::receiver::from_hub::FromHub;
use crate::receiver::reply::Reply;
use crate::receiver::routes::{Failed, NextId, fail, header};

fn report(kind: &str, config: &ServerConfig, ids: &NextId, reply_to: Option<u64>, file: StoredFile) -> Reply<FileReport> {
  let header = header(kind, config, ids, reply_to);
  Reply::new(FileReport { header, server: config.server_name.clone(), file })
}

// a file on its way in. if the route stops before it's all there (an error, the hub hung up), the
// part file goes
struct Upload<'a> {
  files: &'a Files,
  name: &'a str,
  done: bool,
}

impl Drop for Upload<'_> {
  fn drop(&mut self) {
    if !self.done {
      self.files.0.lock().unwrap().abandon(self.name);
    }
  }
}

// the bytes into the part file, the checksum added up on the way. none if there are more than limit
async fn write_part(data: Data<'_>, part: &Path, limit: ByteUnit) -> io::Result<Option<(u64, String)>> {
  let mut stream = data.open(limit + 1.bytes()); // one byte over says it's too big
  let mut file = File::create(part).await?;
  let mut sum = Checksum::new();
  let mut buf = vec![0; 64 * 1024];
  let mut bytes = 0;
  loop {
    let n = stream.read(&mut buf).await?;
    if n == 0 {
      break;
    }
    bytes += n as u64;
    if bytes > limit.as_u64() {
      return Ok(None);
    }
    sum.update(&buf[..n]);
    file.write_all(&buf[..n]).await?;
  }
  file.sync_all().await?; // on the disk before it's called ready
  Ok(Some((bytes, sum.hex())))
}

// a file's bytes in (X-Packet-Id says which packet they are) -> files_dir/<name>, replacing one by
// that name -> FileReport (file_stored) out. the answer only comes once all of it is written, so
// from then on a render can use it. its checksum is of what came, the hub checks it against its own
#[put("/files/<name>", data = "<data>")]
pub async fn store_file(_hub: FromHub, name: &str, id: PacketId, data: Data<'_>, limits: &Limits,
  config: &State<ServerConfig>, ids: &State<NextId>, files: &State<Files>) -> Result<Reply<FileReport>, Failed> {
  let bad = |status: Status, reason: String| fail(config, ids, status, id.0, reason);
  check_file(name).map_err(|reason| bad(Status::BadRequest, reason))?;

  let part = files.0.lock().unwrap().begin(name).map_err(|reason| bad(Status::Conflict, reason))?;
  let mut upload = Upload { files: files.inner(), name, done: false };
  let limit = limits.get("file").unwrap_or(128.mebibytes());
  let written = write_part(data, &part, limit).await
    .map_err(|e| bad(Status::InternalServerError, format!("couldn't store {name}: {e}")))?;
  let (bytes, checksum) = written.ok_or_else(|| bad(Status::PayloadTooLarge, format!("{name} is over the {limit} file limit")))?;

  let file = files.0.lock().unwrap().finish(name, bytes, checksum)
    .map_err(|e| bad(Status::InternalServerError, format!("couldn't store {name}: {e}")))?;
  upload.done = true;
  info!("stored file {name} ({bytes} bytes)");
  Ok(report("file_stored", config, ids, id.0, file))
}

// every file, ready or still coming
#[get("/files")]
pub fn list_files(_hub: FromHub, config: &State<ServerConfig>, ids: &State<NextId>, files: &State<Files>) -> Reply<FileList> {
  let files = files.0.lock().unwrap().list();
  Reply::new(FileList { header: header("file_list", config, ids, None), server: config.server_name.clone(), files })
}

// deletes it, back comes the file as it was. not while it's still coming
#[delete("/files/<name>")]
pub fn remove_file(_hub: FromHub, name: &str, config: &State<ServerConfig>, ids: &State<NextId>,
  files: &State<Files>) -> Result<Reply<FileReport>, Failed> {
  let bad = |status: Status, reason: String| fail(config, ids, status, None, reason);
  check_file(name).map_err(|reason| bad(Status::BadRequest, reason))?;

  let mut store = files.0.lock().unwrap();
  if store.coming(name) {
    return Err(bad(Status::Conflict, format!("{name} is still coming, remove it once it's stored")));
  }
  let removed = store.remove(name).map_err(|e| bad(Status::InternalServerError, format!("couldn't remove {name}: {e}")))?;
  let file = removed.ok_or_else(|| bad(Status::NotFound, format!("no file called {name:?}")))?;
  info!("removed file {name}");
  Ok(report("file_removed", config, ids, None, file))
}
