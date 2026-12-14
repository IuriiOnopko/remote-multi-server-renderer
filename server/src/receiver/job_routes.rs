use rocket::State;
use rocket::http::Status;

use crate::files::store::Files;
use crate::jobs::runner;
use crate::jobs::store::Jobs;
use crate::network_objects::json_message::JsonMessage;
use crate::network_objects::server_packets::{Job, JobData, JobReport, JobState, RunJob, check_job};
use crate::receiver::config::ServerConfig;
use crate::receiver::from_hub::FromHub;
use crate::receiver::reply::Reply;
use crate::receiver::routes::{Failed, NextId, fail, header};

fn report(kind: &str, config: &ServerConfig, ids: &NextId, reply_to: Option<u64>, job: Job) -> Reply<JobReport> {
  let header = header(kind, config, ids, reply_to);
  Reply::new(JobReport { header, server: config.server_name.clone(), job })
}

// JobData in -> its data is kept in jobs_dir under the job's name -> JobReport (job_stored) out
#[post("/jobs", data = "<text>")]
pub fn store_job(_hub: FromHub, text: String, config: &State<ServerConfig>, ids: &State<NextId>,
  jobs: &State<Jobs>) -> Result<Reply<JobReport>, Failed> {
  let bad = |status: Status, reply_to: Option<u64>, reason: String| fail(config, ids, status, reply_to, reason);

  let packet = JobData::import_json(&text).map_err(|e| bad(Status::BadRequest, None, e.to_string()))?;
  let id = packet.header.id;
  if packet.header.kind != "job_data" {
    let reason = format!("/jobs takes kind \"job_data\", got {:?}", packet.header.kind);
    return Err(bad(Status::BadRequest, Some(id), reason));
  }
  packet.check().map_err(|reason| bad(Status::BadRequest, Some(id), reason))?;

  let mut store = jobs.0.lock().unwrap();
  if store.jobs.get(&packet.job).is_some_and(|entry| entry.job.state == JobState::Running) {
    let reason = format!("{} is running, DELETE /jobs/{} first", packet.job, packet.job);
    return Err(bad(Status::Conflict, Some(id), reason));
  }
  let job = store.put(&packet.job, &packet.data)
    .map_err(|e| bad(Status::InternalServerError, Some(id), format!("couldn't store {}: {e}", packet.job)))?;
  info!("stored {} ({} bytes) from {}", job.name, job.bytes, packet.header.sender);

  Ok(report("job_stored", config, ids, Some(id), job))
}

// RunJob in -> run_command gets the job's data -> JobReport (job_started) out.
// how it ends is written down by the watcher, GET /jobs/<job> shows it
#[post("/run", data = "<text>")]
pub fn run_job(_hub: FromHub, text: String, config: &State<ServerConfig>, ids: &State<NextId>,
  jobs: &State<Jobs>, files: &State<Files>) -> Result<Reply<JobReport>, Failed> {
  let bad = |status: Status, reply_to: Option<u64>, reason: String| fail(config, ids, status, reply_to, reason);

  let packet = RunJob::import_json(&text).map_err(|e| bad(Status::BadRequest, None, e.to_string()))?;
  let id = packet.header.id;
  if packet.header.kind != "run_job" {
    let reason = format!("/run takes kind \"run_job\", got {:?}", packet.header.kind);
    return Err(bad(Status::BadRequest, Some(id), reason));
  }
  packet.check().map_err(|reason| bad(Status::BadRequest, Some(id), reason))?;

  let mut store = jobs.0.lock().unwrap();
  match store.jobs.get(&packet.job) {
    None => return Err(bad(Status::NotFound, Some(id), format!("no job called {:?}", packet.job))),
    Some(entry) if entry.job.state == JobState::Running => {
      return Err(bad(Status::Conflict, Some(id), format!("{} is running already", packet.job)));
    } 
    Some(_) => {}
  }

  let files_dir = files.0.lock().unwrap().dir().to_path_buf();
  let job = runner::start(&mut store, &packet.job, &config.run_command, &files_dir)
    .map_err(|reason| bad(Status::InternalServerError, Some(id), reason))?;
  drop(store);
  info!("running {} for {}", job.name, packet.header.sender);

  rocket::tokio::spawn(runner::watch(jobs.inner().clone(), job.name.clone()));
  Ok(report("job_started", config, ids, Some(id), job))
}

// how a job is doing
#[get("/jobs/<name>")]
pub fn get_job(_hub: FromHub, name: &str, config: &State<ServerConfig>, ids: &State<NextId>,
  jobs: &State<Jobs>) -> Result<Reply<JobReport>, Failed> {
  check_job(name).map_err(|reason| fail(config, ids, Status::BadRequest, None, reason))?;
  let job = jobs.0.lock().unwrap().report(name); // progress read fresh if it runs
  let job = job.ok_or_else(|| fail(config, ids, Status::NotFound, None, format!("no job called {name:?}")))?;
  Ok(report("job_report", config, ids, None, job))
}

// stops it if it runs, then forgets it and its folder. back comes the job as it was
#[delete("/jobs/<name>")]
pub fn remove_job(_hub: FromHub, name: &str, config: &State<ServerConfig>, ids: &State<NextId>,
  jobs: &State<Jobs>) -> Result<Reply<JobReport>, Failed> {
  check_job(name).map_err(|reason| fail(config, ids, Status::BadRequest, None, reason))?;
  let removed = jobs.0.lock().unwrap().remove(name)
    .map_err(|e| fail(config, ids, Status::InternalServerError, None, format!("couldn't remove {name}: {e}")))?;
  let job = removed.ok_or_else(|| fail(config, ids, Status::NotFound, None, format!("no job called {name:?}")))?;
  info!("removed {}", job.name);
  Ok(report("job_removed", config, ids, None, job))
}
