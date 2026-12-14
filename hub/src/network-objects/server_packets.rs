use rocket::serde::{Deserialize, Serialize};

use crate::network_objects::file_packets::StoredFile;
use crate::network_objects::json_message::JsonMessage;
use crate::network_objects::packet_header::PacketHeader;

// what the hub says to a render server over wg0, and what the server says back.
// the server crate reads this same file (server/src/network-objects/mod.rs)

// where a job is at on its server
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(crate = "rocket::serde", rename_all = "lowercase")]
pub enum JobState {
  Stored,  // the data is on the server, nothing ran yet
  Running, // run_command has it
  Done,    // run_command exited with 0
  Failed,  // exited with something else, was killed, or the server restarted under it
}

// a job as the server keeps it: the data the hub sent, and how running it went
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(crate = "rocket::serde")]
pub struct Job {
  pub name: String,
  pub state: JobState,
  pub bytes: u64,                // size of the stored data
  pub stored: u64,               // unix time
  pub started: Option<u64>,
  pub finished: Option<u64>,
  pub exit_code: Option<i32>,    // none while it runs, or when it was killed
  pub output_bytes: Option<u64>, // size of what run_command wrote
  pub progress: Option<Progress>, // how far it got, none if run_command doesn't say
  pub log: String,               // the last lines run_command printed, as it goes while it runs
}

// <job>/progress as run_command last wrote it (JSON, raytracer/src/job/progress.rs). only done and
// total have to be there, percent the server works out itself
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(crate = "rocket::serde")]
pub struct Progress {
  #[serde(default)]
  pub phase: String,        // loading, rendering, writing, done
  pub done: u64,            // pixels finished
  pub total: u64,           // pixels in the job
  #[serde(default)]
  pub percent: f32,         // done of total, to 0.1
  #[serde(default)]
  pub secs: f32,            // since run_command started
  #[serde(default)]
  pub rate: f32,            // pixels a second
  pub eta: Option<f32>,     // seconds left at that rate
  pub threads: Option<u32>, // what it renders on
}

// hub -> server, POST /jobs: keep this data under this name. the same name again replaces it
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "rocket::serde")]
pub struct JobData {
  pub header: PacketHeader,
  pub job: String,  // its name, letters, digits, - and _
  pub data: String, // what run_command gets, later a scene for the ray tracer
}

// hub -> server, POST /run: hand the job's data to run_command
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "rocket::serde")]
pub struct RunJob {
  pub header: PacketHeader,
  pub job: String,
}

// server -> hub, the answer to anything about one job. kind says what happened:
// job_stored, job_started, job_report (GET /jobs/<job>) or job_removed (DELETE /jobs/<job>)
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "rocket::serde")]
pub struct JobReport {
  pub header: PacketHeader,
  pub server: String, // which server has the job, the hub passes reports on to your devices
  pub job: Job,
}

// a render server about itself
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(crate = "rocket::serde")]
pub struct ServerInfo {
  pub name: String,
  pub threads: u32,   // what it can run at once
  pub up_since: u64,  // unix time
  pub jobs: Vec<Job>,
  #[serde(default)]   // a record from before there were files
  pub files: Vec<StoredFile>,
}

// server -> hub, GET /status
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "rocket::serde")]
pub struct ServerStatus {
  pub header: PacketHeader,
  pub info: ServerInfo,
}

impl JobData {
  pub fn check(&self) -> Result<(), String> { check_job(&self.job) }
}

impl RunJob {
  pub fn check(&self) -> Result<(), String> { check_job(&self.job) }
}

// a job's name is a folder on the server, so nothing that could step out of the jobs folder
pub fn check_job(name: &str) -> Result<(), String> {
  let ok = (1..=64).contains(&name.len())
    && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_');
  if ok { Ok(()) } else { Err(format!("job should be 1-64 letters, digits, - or _, got {name:?}")) }
}

impl JsonMessage for JobData {
  fn header(&self) -> &PacketHeader { &self.header }
}

impl JsonMessage for RunJob {
  fn header(&self) -> &PacketHeader { &self.header }
}

impl JsonMessage for JobReport {
  fn header(&self) -> &PacketHeader { &self.header }
}

impl JsonMessage for ServerStatus {
  fn header(&self) -> &PacketHeader { &self.header }
}
