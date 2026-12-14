// the render servers the hub knows: the stored list, and the script that makes them peers of wg0

pub mod registry; // devices.json, loaded at launch and saved after every change
pub mod wg_link;  // runs deploy/hub-link.sh (through sudo) to add or drop a server on the hub's wg0
