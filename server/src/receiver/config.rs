use std::net::IpAddr;
use std::path::PathBuf;

use rocket::serde::Deserialize;

// read from Rocket.toml, [debug] for cargo run and [release] for cargo run --release
#[derive(Deserialize, Debug)]
#[serde(crate = "rocket::serde")]
pub struct ServerConfig {
  pub server_name: String,      // sender in every packet the server sends
  pub hub_address: IpAddr,      // the only address that gets an answer, the hub's end of wg0
  pub jobs_dir: PathBuf,        // the data the hub sends, a folder for every job
  pub files_dir: PathBuf,       // the files the hub passes on, run_command gets it as RENDER_FILES
  pub run_command: Vec<String>, // what a job's data is handed to, later the ray tracer
}
