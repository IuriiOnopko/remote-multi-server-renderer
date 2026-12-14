#[macro_use]
extern crate rocket;

#[path = "network-objects/mod.rs"] // the folder has a dash, a mod name can't
mod network_objects; // what is sent to and from the hub, as JSON
mod receiver;        // rocket: config, who may connect, routes
mod devices;         // servers the hub links to over WireGuard
mod servers;         // the render server on each of them, called over wg0, and what it said

use rocket::fairing::AdHoc;
use rocket::figment::Figment;
use rocket::{Build, Rocket};

use receiver::config::HubConfig;
use receiver::device_routes;
use receiver::server_routes;
use receiver::file_routes;
use receiver::output_routes;
use receiver::routes::{self, NextId};

// the hub on a given config, the tests hand it their own
pub fn hub(figment: Figment) -> Rocket<Build> {
  rocket::custom(figment)
    .attach(AdHoc::config::<HubConfig>()) // hub_name + wg_subnet, launch fails if they're missing
    .attach(devices::registry::fairing()) // devices_file, after the config
    .attach(servers::farm::fairing())     // servers_file and the http client, after the config
    .attach(servers::poll::fairing())     // every poll_secs, once it's up
    .manage(NextId::default())
    .mount("/", routes![routes::ping, routes::test])
    .mount("/", routes![device_routes::add_device, device_routes::list_devices, device_routes::remove_device])
    .mount("/", routes![server_routes::list_servers, server_routes::send_job, server_routes::run_job,
      server_routes::get_job, server_routes::remove_job])
    .mount("/", routes![file_routes::send_file, file_routes::list_files, file_routes::remove_file])
    .mount("/", routes![output_routes::job_output])
    .mount("/", routes![file_routes::send_file_to_all]) // one file for every render server at once
    .register("/", catchers![routes::error])
}

#[launch]
fn rocket() -> _ {
  hub(rocket::Config::figment()) // Rocket.toml
}
