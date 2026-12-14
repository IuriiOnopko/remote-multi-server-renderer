// the rocket side of a render server: what it reads from Rocket.toml, who it answers, what it answers

pub mod config;     // server name, the hub's address, the jobs and files folders, run_command
pub mod from_hub;   // request guard, only the hub gets in
pub mod reply;      // a packet as the response, two of its headers copied into HTTP headers
pub mod routes;     // ping, status, and the catcher for everything that goes wrong
pub mod job_routes; // storing a job's data, running it, how it went, removing it
pub mod file_routes; // storing a file, which ones are there, removing one
pub mod output_routes; // what a finished job wrote, back to the hub

#[cfg(test)]
mod tests;
