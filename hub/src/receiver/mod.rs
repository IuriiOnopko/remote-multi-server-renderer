// the rocket side of the hub: what it reads from Rocket.toml, who it lets in, what it answers

pub mod config;  // hub name and the WireGuard subnet
pub mod wg_peer; // request guard, only requests that came through the tunnel
pub mod reply;   // a packet as the response, two of its headers copied into HTTP headers
pub mod routes;  // ping, test, and the catcher for everything that goes wrong
pub mod device_routes; // AddDevice, the device list, removing a device
pub mod server_routes; // the render servers' status, and their jobs passed on over wg0
pub mod file_routes;   // files passed on to a render server, its file list, removing one
pub mod output_routes; // a finished job's output, passed back from its server

#[cfg(test)]
mod tests;
#[cfg(test)]
mod device_tests;
#[cfg(test)]
mod server_tests;
#[cfg(test)]
mod file_tests;
#[cfg(test)]
mod output_tests;
