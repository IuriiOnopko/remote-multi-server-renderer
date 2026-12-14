use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use rocket::fairing::AdHoc;

use crate::jobs::store::now;
use crate::network_objects::file_packets::{Checksum, StoredFile, check_file};
use crate::receiver::config::ServerConfig;

// the files the hub passed on, flat in files_dir under their own names. one that's still coming is
// written to .<name>.<n>.part and renamed over once all of it is there, so a render never reads half
// a file, and one being replaced stays whole for whoever has it open
pub struct FileStore {
  dir: PathBuf,                            // absolute, run_command gets it
  pub files: BTreeMap<String, StoredFile>, // all there
  coming: BTreeMap<String, Coming>,        // still coming
  parts: u64,                              // numbers the part files
}

struct Coming {
  part: PathBuf,
  started: u64,
}

// managed state, the same kind of lock as Jobs
#[derive(Clone)]
pub struct Files(pub Arc<Mutex<FileStore>>);

impl FileStore {
  // every file in files_dir, read once for its checksum. part files are what a restart cut off
  pub fn load(dir: &Path) -> Result<FileStore, String> {
    let at = |e: io::Error| format!("{}: {e}", dir.display());
    fs::create_dir_all(dir).map_err(at)?;
    let dir = fs::canonicalize(dir).map_err(at)?;

    let mut files = BTreeMap::new();
    for entry in fs::read_dir(&dir).map_err(at)? {
      let path = entry.map_err(at)?.path();
      let Some(name) = path.file_name().and_then(|n| n.to_str()).map(String::from) else { continue };
      if name.starts_with('.') && name.ends_with(".part") {
        let _ = fs::remove_file(&path);
      } else if check_file(&name).is_ok() && path.is_file() {
        match describe(&path, &name) {
          Ok(file) => { files.insert(name, file); }
          Err(e) => warn!("leaving out {}: {e}", path.display()),
        }
      }
    }
    Ok(FileStore { dir, files, coming: BTreeMap::new(), parts: 0 })
  }

  pub fn dir(&self) -> &Path {
    &self.dir
  }

  // every file by name, the ones still coming with ready false and the bytes so far.
  // one being replaced is there twice, the old one is ready until the new one is
  pub fn list(&self) -> Vec<StoredFile> {
    let coming = self.coming.iter().map(|(name, coming)| StoredFile {
      name: name.clone(),
      bytes: fs::metadata(&coming.part).map_or(0, |m| m.len()),
      stored: coming.started,
      checksum: None,
      ready: false,
    });
    let mut all: Vec<StoredFile> = self.files.values().cloned().chain(coming).collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
  }

  pub fn coming(&self, name: &str) -> bool {
    self.coming.contains_key(name)
  }

  // a file starts coming, back comes the part file to write it to. one at a time for a name
  pub fn begin(&mut self, name: &str) -> Result<PathBuf, String> {
    if self.coming(name) {
      return Err(format!("{name} is coming already"));
    }
    self.parts += 1;
    let part = self.dir.join(format!(".{name}.{}.part", self.parts));
    self.coming.insert(name.into(), Coming { part: part.clone(), started: now() });
    Ok(part)
  }

  // all of it came: the part file becomes the file, ready from here on
  pub fn finish(&mut self, name: &str, bytes: u64, checksum: String) -> io::Result<StoredFile> {
    let coming = self.coming.remove(name).ok_or_else(|| io::Error::other(format!("{name} isn't coming")))?;
    if let Err(e) = fs::rename(&coming.part, self.dir.join(name)) {
      let _ = fs::remove_file(&coming.part);
      return Err(e);
    }
    let file = StoredFile { name: name.into(), bytes, stored: now(), checksum: Some(checksum), ready: true };
    self.files.insert(name.into(), file.clone());
    Ok(file)
  }

  // it didn't all come, nothing of it stays
  pub fn abandon(&mut self, name: &str) {
    if let Some(coming) = self.coming.remove(name) {
      let _ = fs::remove_file(coming.part);
    }
  }

  // forgets the file and deletes it. back comes the file as it was
  pub fn remove(&mut self, name: &str) -> io::Result<Option<StoredFile>> {
    let Some(file) = self.files.remove(name) else { return Ok(None) };
    fs::remove_file(self.dir.join(name))?;
    Ok(Some(file))
  }
}

// a file already on disk, as a StoredFile
fn describe(path: &Path, name: &str) -> io::Result<StoredFile> {
  let mut file = File::open(path)?;
  let mut sum = Checksum::new();
  let mut buf = vec![0; 64 * 1024];
  let mut bytes = 0;
  loop {
    let n = file.read(&mut buf)?;
    if n == 0 {
      break;
    }
    sum.update(&buf[..n]);
    bytes += n as u64;
  }
  let modified = fs::metadata(path)?.modified().ok();
  let stored = modified.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
  Ok(StoredFile { name: name.into(), bytes, stored, checksum: Some(sum.hex()), ready: true })
}

// loads files_dir at launch, next to the jobs
pub fn fairing() -> AdHoc {
  AdHoc::try_on_ignite("files", |rocket| async move {
    let Some(dir) = rocket.state::<ServerConfig>().map(|c| c.files_dir.clone()) else {
      return Err(rocket);
    };

    match FileStore::load(&dir) {
      Ok(store) => {
        info!("{} file(s) in {}", store.files.len(), store.dir.display());
        Ok(rocket.manage(Files(Arc::new(Mutex::new(store)))))
      }
      Err(e) => {
        error!("can't load the files: {e}");
        Err(rocket)
      }
    }
  })
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;

  /// A file that is still arriving is listed but not ready: it has no checksum yet, a second upload of the same
  /// name is refused, and nothing appears under its real name until `finish`. An abandoned upload leaves no
  /// part file behind.
  #[test]
  fn coming_files_arent_ready() {
    let dir = std::env::temp_dir().join(format!("render-server-{}-coming", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let mut store = FileStore::load(&dir).unwrap();

    let part = store.begin("vase.obj").unwrap();
    fs::write(&part, "v 0").unwrap();
    assert!(store.begin("vase.obj").is_err()); // Only one upload of a name at a time.
    let file = &store.list()[0];
    assert_eq!((file.ready, file.bytes, &file.checksum), (false, 3, &None)); // The bytes received so far.
    assert!(!dir.join("vase.obj").exists());

    let file = store.finish("vase.obj", 3, "abc".into()).unwrap();
    assert!(file.ready && dir.join("vase.obj").exists() && !part.exists());
    assert_eq!(store.list(), [file]);

    let part = store.begin("table.obj").unwrap();
    fs::write(&part, "half").unwrap();
    store.abandon("table.obj");
    assert!(!part.exists() && !store.coming("table.obj"));
    let _ = fs::remove_dir_all(&dir);
  }
}
