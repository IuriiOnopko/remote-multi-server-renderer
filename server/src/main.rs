#[macro_use]
extern crate rocket;

#[path = "network-objects/mod.rs"] // the folder has a dash, a mod name can't
mod network_objects; // what the hub and the server send each other, the hub's own files
mod receiver;        // rocket: config, only the hub may connect, routes
mod jobs;            // the data the hub sends, kept on disk, and the binary it's handed to
mod files;           // models, textures, .blend files the hub passes on, kept for renders

use rocket::fairing::AdHoc;
use rocket::figment::Figment;
use rocket::{Build, Rocket};

use receiver::config::ServerConfig;
use receiver::file_routes;
use receiver::job_routes;
use receiver::output_routes;
use receiver::routes::{self, NextId, UpSince};

// the server on a given config, the tests hand it their own
pub fn server(figment: Figment) -> Rocket<Build> {
  rocket::custom(figment)
    .attach(AdHoc::config::<ServerConfig>()) // server_name, hub_address, ... launch fails if they're missing
    .attach(jobs::store::fairing())          // jobs_dir, after the config
    .attach(files::store::fairing())         // files_dir, after the config
    .manage(NextId::default())
    .manage(UpSince::now())
    .mount("/", routes![routes::ping, routes::status])
    .mount("/", routes![job_routes::store_job, job_routes::run_job, job_routes::get_job, job_routes::remove_job])
    .mount("/", routes![file_routes::store_file, file_routes::list_files, file_routes::remove_file])
    .mount("/", routes![output_routes::job_output])
    .register("/", catchers![routes::error])
}

#[launch]
fn rocket() -> _ {
  server(rocket::Config::figment()) // Rocket.toml
}
