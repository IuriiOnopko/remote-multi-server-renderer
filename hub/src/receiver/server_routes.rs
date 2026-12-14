use rocket::State;
use rocket::http::Status;

use crate::devices::registry::Devices;
use crate::network_objects::device_packets::Device;
use crate::network_objects::json_message::JsonMessage;
use crate::network_objects::server_list::ServerList;
use crate::network_objects::server_packets::{JobData, JobReport, RunJob, check_job};
use crate::receiver::config::HubConfig;
use crate::receiver::device_routes::{fail, header};
use crate::receiver::reply::Reply;
use crate::receiver::routes::{Failed, NextId};
use crate::receiver::wg_peer::WgPeer;
use crate::servers::client::CallError;
use crate::servers::farm::Farm;

// your devices tell the hub what a render server should do, the hub passes it on over wg0 and
// writes down what it hears. the packets are the server's own (server_packets.rs), the hub puts
// its own header on them both ways

pub async fn device(devices: &Devices, name: &str) -> Option<Device> {
  devices.0.lock().await.find(name).cloned()
}

// the server's report with the hub's header, as the answer to your packet
fn pass_on(report: JobReport, config: &HubConfig, ids: &NextId, reply_to: Option<u64>) -> Reply<JobReport> {
  let header = header(&report.header.kind, config, ids, reply_to);
  Reply::new(JobReport { header, ..report })
}

pub fn call_failed(config: &HubConfig, ids: &NextId, reply_to: Option<u64>, e: CallError) -> Failed {
  fail(config, ids, e.status, reply_to, e.reason)
}

// asks every server for its status now, records it -> ServerList out
#[get("/servers")]
pub async fn list_servers(_peer: WgPeer, config: &State<HubConfig>, ids: &State<NextId>,
  devices: &State<Devices>, farm: &State<Farm>) -> Reply<ServerList> {
  let devices = devices.0.lock().await.devices.clone();
  let servers = farm.refresh(&devices).await;
  Reply::new(ServerList { header: header("server_list", config, ids, None), servers })
}

// JobData in -> the server keeps it -> its JobReport (job_stored) out
#[post("/servers/<name>/jobs", data = "<text>")]
pub async fn send_job(peer: WgPeer, name: &str, text: String, config: &State<HubConfig>, ids: &State<NextId>,
  devices: &State<Devices>, farm: &State<Farm>) -> Result<Reply<JobReport>, Failed> {
  let bad = |status: Status, reply_to: Option<u64>, reason: String| fail(config, ids, status, reply_to, reason);

  let packet = JobData::import_json(&text).map_err(|e| bad(Status::BadRequest, None, e.to_string()))?;
  let id = packet.header.id;
  if packet.header.kind != "job_data" {
    let reason = format!("/servers/{name}/jobs takes kind \"job_data\", got {:?}", packet.header.kind);
    return Err(bad(Status::BadRequest, Some(id), reason));
  }
  packet.check().map_err(|reason| bad(Status::BadRequest, Some(id), reason))?;
  let device = device(devices, name).await
    .ok_or_else(|| bad(Status::NotFound, Some(id), format!("no device called {name:?}")))?;
  info!("job_data {} ({} bytes) for {} from {} ({})", packet.job, packet.data.len(), name, packet.header.sender, peer.0);

  let out = JobData { header: header("job_data", config, ids, None), ..packet };
  let report = farm.post(&device, "/jobs", &out).await.map_err(|e| call_failed(config, ids, Some(id), e))?;
  Ok(pass_on(report, config, ids, Some(id)))
}

// RunJob in -> the server hands the job's data to its run_command -> its JobReport (job_started) out
#[post("/servers/<name>/run", data = "<text>")]
pub async fn run_job(peer: WgPeer, name: &str, text: String, config: &State<HubConfig>, ids: &State<NextId>,
  devices: &State<Devices>, farm: &State<Farm>) -> Result<Reply<JobReport>, Failed> {
  let bad = |status: Status, reply_to: Option<u64>, reason: String| fail(config, ids, status, reply_to, reason);

  let packet = RunJob::import_json(&text).map_err(|e| bad(Status::BadRequest, None, e.to_string()))?;
  let id = packet.header.id;
  if packet.header.kind != "run_job" {
    let reason = format!("/servers/{name}/run takes kind \"run_job\", got {:?}", packet.header.kind);
    return Err(bad(Status::BadRequest, Some(id), reason));
  }
  packet.check().map_err(|reason| bad(Status::BadRequest, Some(id), reason))?;
  let device = device(devices, name).await
    .ok_or_else(|| bad(Status::NotFound, Some(id), format!("no device called {name:?}")))?;
  info!("run_job {} on {} from {} ({})", packet.job, name, packet.header.sender, peer.0);

  let out = RunJob { header: header("run_job", config, ids, None), ..packet };
  let report = farm.post(&device, "/run", &out).await.map_err(|e| call_failed(config, ids, Some(id), e))?;
  Ok(pass_on(report, config, ids, Some(id)))
}

// how a job on that server is doing
#[get("/servers/<name>/jobs/<job>")]
pub async fn get_job(_peer: WgPeer, name: &str, job: &str, config: &State<HubConfig>, ids: &State<NextId>,
  devices: &State<Devices>, farm: &State<Farm>) -> Result<Reply<JobReport>, Failed> {
  check_job(job).map_err(|reason| fail(config, ids, Status::BadRequest, None, reason))?;
  let device = device(devices, name).await
    .ok_or_else(|| fail(config, ids, Status::NotFound, None, format!("no device called {name:?}")))?;
  let report = farm.get(&device, &format!("/jobs/{job}")).await.map_err(|e| call_failed(config, ids, None, e))?;
  Ok(pass_on(report, config, ids, None))
}

// the server stops the job if it runs and forgets it
#[delete("/servers/<name>/jobs/<job>")]
pub async fn remove_job(_peer: WgPeer, name: &str, job: &str, config: &State<HubConfig>, ids: &State<NextId>,
  devices: &State<Devices>, farm: &State<Farm>) -> Result<Reply<JobReport>, Failed> {
  check_job(job).map_err(|reason| fail(config, ids, Status::BadRequest, None, reason))?;
  let device = device(devices, name).await
    .ok_or_else(|| fail(config, ids, Status::NotFound, None, format!("no device called {name:?}")))?;
  let report = farm.delete(&device, &format!("/jobs/{job}")).await.map_err(|e| call_failed(config, ids, None, e))?;
  info!("removed job {job} on {name}");
  Ok(pass_on(report, config, ids, None))
}
