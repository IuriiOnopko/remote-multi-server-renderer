use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rocket::fairing::AdHoc;
use rocket::serde::json;
use rocket::tokio::sync::Mutex;

use crate::network_objects::device_packets::Device;
use crate::receiver::config::HubConfig;

// servers the hub has links to, kept in devices_file so they survive a restart
pub struct Registry {
  path: PathBuf,
  pub devices: Vec<Device>,
}

// managed state. a tokio mutex, it stays locked while hub-link runs
pub struct Devices(pub Mutex<Registry>);

impl Registry {
  // no file yet -> no devices yet
  pub fn load(path: &Path) -> Result<Registry, String> {
    let devices = match fs::read_to_string(path) {
      Ok(text) => json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?,
      Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
      Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    Ok(Registry { path: path.to_path_buf(), devices })
  }

  // write a copy, then rename it over, so a crash never leaves half a file
  pub fn save(&self) -> io::Result<()> {
    let text = json::to_pretty_string(&self.devices).map_err(io::Error::other)?;
    let tmp = self.path.with_extension("json.tmp");
    fs::write(&tmp, text + "\n")?;
    fs::rename(&tmp, &self.path)
  }

  pub fn find(&self, name: &str) -> Option<&Device> {
    self.devices.iter().find(|d| d.name == name)
  }

  // smallest address number nobody has, 2-254 (.1 is the hub)
  pub fn free_id(&self) -> Option<u8> {
    (2..=254).find(|id| self.devices.iter().all(|d| d.id != *id))
  }
}

// loads devices_file at launch, a broken file stops the launch instead of being written over
pub fn fairing() -> AdHoc {
  AdHoc::try_on_ignite("devices", |rocket| async move {
    let Some(path) = rocket.state::<HubConfig>().map(|c| c.devices_file.clone()) else {
      return Err(rocket);
    };
    match Registry::load(&path) {
      Ok(registry) => Ok(rocket.manage(Devices(Mutex::new(registry)))),
      Err(e) => {
        error!("can't load the devices: {e}");
        Err(rocket)
      }
    }
  })
}
