use std::time::Duration;

use rocket::fairing::AdHoc;
use rocket::tokio::time::sleep;

use crate::devices::registry::Registry;
use crate::receiver::config::HubConfig;
use crate::servers::farm::Farm;

// asks every server for its status every poll_secs (0: never), so servers_file stays fresh without
// anyone asking. the device list is read from devices_file, the device routes keep it up to date
pub fn fairing() -> AdHoc {
  AdHoc::on_liftoff("poll servers", |rocket| Box::pin(async move {
    let (Some(config), Some(farm)) = (rocket.state::<HubConfig>(), rocket.state::<Farm>()) else { return };
    if config.poll_secs == 0 {
      return;
    }
    let (every, file, farm) = (Duration::from_secs(config.poll_secs), config.devices_file.clone(), farm.clone());

    rocket::tokio::spawn(async move {
      loop {
        match Registry::load(&file) {
          Ok(registry) => {
            let records = farm.refresh(&registry.devices).await;
            let up = records.iter().filter(|r| r.reachable).count();
            debug!("polled {} server(s), {up} answered", records.len());
          }
          Err(e) => warn!("can't read the devices to poll them: {e}"),
        }
        sleep(every).await;
      }
    });
  }))
}
