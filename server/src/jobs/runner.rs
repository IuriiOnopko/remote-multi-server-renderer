use std::fs::{self, File};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use rocket::tokio::time::sleep;

use crate::jobs::store::{Jobs, LOG_LINES, Store, now, read_progress, tail};
use crate::network_objects::server_packets::{Job, JobState};

// hands a stored job to run_command: run_command... <job>/data <job>/output <job>/progress,
// printing into <job>/log. later run_command is the ray tracer, reading a scene from data, writing
// pixels to output, and how far it is (JSON) to progress every so often.
// RENDER_FILES is files_dir, where the files the hub passed on are
pub fn start(store: &mut Store, name: &str, run_command: &[String], files_dir: &Path) -> Result<Job, String> {
  let (program, first) = run_command.split_first().ok_or("run_command is empty in Rocket.toml")?;
  let folder = store.folder(name);
  let log = File::create(folder.join("log")).map_err(|e| format!("can't make {name}/log: {e}"))?;
  let log_too = log.try_clone().map_err(|e| e.to_string())?; // stdout and stderr both
  let _ = fs::remove_file(folder.join("output"));
  let _ = fs::remove_file(folder.join("progress")); // last run's

  // reiniting program per start request
  // TODO: will need to update the raytracer code to support this workflow
  let child = Command::new(program)
    .args(first)
    .arg(folder.join("data"))
    .arg(folder.join("output"))
    .arg(folder.join("progress"))
    .env("RENDER_FILES", files_dir)
    .stdin(Stdio::null())
    .stdout(log_too)
    .stderr(log)
    .spawn()
    .map_err(|e| format!("can't run {program}: {e}"))?;

  let entry = store.jobs.get_mut(name).ok_or_else(|| format!("no job called {name:?}"))?;
  entry.child = Some(child);
  let job = &mut entry.job;
  job.state = JobState::Running;
  job.started = Some(now());
  job.finished = None;
  job.exit_code = None;
  job.output_bytes = None;
  job.progress = None;
  job.log = String::new();
  let job = job.clone();
  store.save(&job).map_err(|e| format!("couldn't save {name}: {e}"))?;
  Ok(job)
}

// INVLD looks at the job every 0.25 s until run_command exits. there's no process support in rocket's
// tokio, so no waiting on it, just asking
// TODO: deep sleep logic?
pub async fn watch(jobs: Jobs, name: String) {
  loop {
    sleep(Duration::from_millis(10)).await;
    if ended(&jobs, &name) {
      return;
    }
  }
}

// true once there's nothing left to watch: it exited (and is written down) or it was removed
// checks all conditions one by one
fn ended(jobs: &Jobs, name: &str) -> bool {
  let mut store = jobs.0.lock().unwrap();
  let folder = store.folder(name);
  let Some(entry) = store.jobs.get_mut(name) else { return true }; // removed, remove() stopped it
  let Some(child) = entry.child.as_mut() else { return true };
  
  let code = match child.try_wait() {
    Ok(None) => return false, // still running
    Ok(Some(status)) => status.code(), // none when a signal ended it
    Err(_) => None,
  };

  entry.child = None;
  let job = &mut entry.job;
  job.state = if code == Some(0) { JobState::Done } else { JobState::Failed };
  job.exit_code = code;
  job.finished = Some(now());
  job.output_bytes = fs::metadata(folder.join("output")).ok().map(|m| m.len());
  job.progress = read_progress(&folder); // where it got to, kept from here on
  job.log = tail(&folder.join("log"), LOG_LINES);
  let job = job.clone();
  if let Err(e) = store.save(&job) {
    error!("couldn't save {name}: {e}");
  }
  info!("{name} ended: {:?}, exit code {code:?}", job.state);
  true
}
