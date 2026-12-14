use std::process::Command;

use rocket::tokio::task;

use crate::network_objects::device_packets::{Device, is_wg_key};

// adds the server as a peer of the hub's wg0 (live and in wg0.conf). back comes the hub's public key
pub async fn add(link_command: &[String], device: &Device) -> Result<String, String> {
  let args = vec![
    "add".to_string(),
    device.public_key.clone(),
    device.address.to_string(),
    device.endpoint.clone(),
    device.name.clone(),
  ];
  let key = run(link_command, args).await?;
  if is_wg_key(&key) { Ok(key) } else { Err(format!("hub-link gave back {key:?} instead of a key")) }
}

pub async fn remove(link_command: &[String], device: &Device) -> Result<(), String> {
  let args = vec!["remove".to_string(), device.public_key.clone(), device.name.clone()];
  run(link_command, args).await.map(|_| ())
}

// link_command from Rocket.toml plus args. stdout comes back trimmed, a failure with its stderr.
// tokio here has no process support, so it runs on a blocking thread
async fn run(link_command: &[String], args: Vec<String>) -> Result<String, String> {
  let command = link_command.to_vec();
  task::spawn_blocking(move || {
    let (program, first) = command.split_first().ok_or("link_command is empty in Rocket.toml")?;
    let out = Command::new(program).args(first).args(&args).output()
      .map_err(|e| format!("can't run {program}: {e}"))?;
    if out.status.success() {
      Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
      Err(format!("{program} failed: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
  })
  .await
  .map_err(|e| e.to_string())?
}
