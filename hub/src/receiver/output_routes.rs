use rocket::State;
use rocket::http::Status;

use crate::devices::registry::Devices;
use crate::network_objects::file_packets::checksum;
use crate::network_objects::job_output::JobOutput;
use crate::network_objects::server_packets::check_job;
use crate::receiver::config::HubConfig;
use crate::receiver::device_routes::fail;
use crate::receiver::routes::{Failed, NextId};
use crate::receiver::server_routes::{call_failed, device};
use crate::receiver::wg_peer::WgPeer;
use crate::servers::farm::Farm;

// what a finished job wrote (the ray tracer's pixels), from its server over wg0 and on to your device.
// the hub checks the server's checksum against the bytes it got, then puts its own on the way out
#[get("/servers/<name>/jobs/<job>/output")]
pub async fn job_output(_peer: WgPeer, name: &str, job: &str, config: &State<HubConfig>, ids: &State<NextId>,
  devices: &State<Devices>, farm: &State<Farm>) -> Result<JobOutput, Failed> {
  check_job(job).map_err(|reason| fail(config, ids, Status::BadRequest, None, reason))?;
  let device = device(devices, name).await
    .ok_or_else(|| fail(config, ids, Status::NotFound, None, format!("no device called {name:?}")))?;

  let (bytes, sent) = farm.output(&device, job).await.map_err(|e| call_failed(config, ids, None, e))?;
  let sum = checksum(&bytes);
  if sent.as_deref() != Some(sum.as_str()) {
    let sent = sent.unwrap_or_else(|| "none".into());
    return Err(fail(config, ids, Status::BadGateway, None, format!("{name} sent {job}'s output with checksum {sent}, its bytes come to {sum}")));
  }
  Ok(JobOutput::new(bytes, ids.take()))
}
