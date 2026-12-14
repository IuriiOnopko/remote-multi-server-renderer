use rocket::State;
use rocket::http::Status;

use crate::jobs::store::Jobs;
use crate::network_objects::job_output::JobOutput;
use crate::network_objects::server_packets::{JobState, check_job};
use crate::receiver::config::ServerConfig;
use crate::receiver::from_hub::FromHub;
use crate::receiver::routes::{Failed, NextId, fail};

// what a finished job wrote to <job>/output (the ray tracer's pixels), as its plain bytes with their
// checksum. only once it's done: while it runs the file isn't all there, and a failed job's is no good
#[get("/jobs/<name>/output")]
pub async fn job_output(_hub: FromHub, name: &str, config: &State<ServerConfig>, ids: &State<NextId>,
  jobs: &State<Jobs>) -> Result<JobOutput, Failed> {
  check_job(name).map_err(|reason| fail(config, ids, Status::BadRequest, None, reason))?;
  let found = {
    let store = jobs.0.lock().unwrap();
    store.jobs.get(name).map(|entry| (entry.job.state, store.folder(name).join("output")))
  }; // unlocked before the file is read
  let (state, path) = found.ok_or_else(|| fail(config, ids, Status::NotFound, None, format!("no job called {name:?}")))?;
  if state != JobState::Done {
    let state = format!("{state:?}").to_lowercase();
    return Err(fail(config, ids, Status::Conflict, None, format!("{name} is {state}, its output is there once it's done")));
  }

  let bytes = rocket::tokio::fs::read(&path).await
    .map_err(|e| fail(config, ids, Status::InternalServerError, None, format!("couldn't read {name}'s output: {e}")))?;
  Ok(JobOutput::new(bytes, ids.take()))
}
