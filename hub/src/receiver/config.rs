use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;

use rocket::serde::Deserialize;

// read from Rocket.toml, [debug] for cargo run and [release] for cargo run --release
#[derive(Deserialize, Debug)]
#[serde(crate = "rocket::serde")]
pub struct HubConfig {
  pub hub_name: String,  // sender in every packet the hub sends
  pub wg_subnet: Subnet, // only these addresses get an answer
  // render servers
  pub devices_file: PathBuf,     // the render servers the hub knows, JSON
  pub server_net: Subnet,        // their addresses: the hub is .1, servers .2 and up
  pub hub_endpoint: String,      // the hub's public ip:port, servers connect there
  pub link_command: Vec<String>, // adds / drops a server as a peer of the hub's wg0 (deploy/hub-link.sh)
  // talking to the render server on each of them. defaults, so an older Rocket.toml still launches
  #[serde(default = "server_port")]
  pub server_port: u16,        // where it listens, on the server's wg0 address
  #[serde(default = "servers_file")]
  pub servers_file: PathBuf,   // what each server last said, JSON
  #[serde(default)]
  pub poll_secs: u64,          // ask them all for their status this often, 0 = only on GET /servers
}

fn server_port() -> u16 { 7878 }
fn servers_file() -> PathBuf { "servers.json".into() }

// IPv4 subnet written like "10.8.0.0/24"
#[derive(Deserialize, Debug, Clone, Copy)]
#[serde(crate = "rocket::serde", try_from = "String")]
pub struct Subnet {
  net: Ipv4Addr,
  prefix: u32, // how many bits from the left are fixed
}

impl Subnet {
  fn mask(&self) -> u32 {
    u32::MAX.checked_shl(32 - self.prefix).unwrap_or(0) // /24 -> 255.255.255.0
  }

  pub fn contains(&self, ip: IpAddr) -> bool {
    // to_canonical: a v4 address can show up as ::ffff:a.b.c.d
    match ip.to_canonical() {
      IpAddr::V4(ip) => u32::from(ip) & self.mask() == u32::from(self.net) & self.mask(),
      IpAddr::V6(_) => false,
    }
  }

  // n-th address in it, 10.21.0.0/24 -> 10.21.0.n
  pub fn host(&self, n: u8) -> Ipv4Addr {
    Ipv4Addr::from(u32::from(self.net) & self.mask() | u32::from(n))
  }
}

impl TryFrom<String> for Subnet {
  type Error = String;

  fn try_from(text: String) -> Result<Self, Self::Error> {
    let bad = || format!("wg_subnet should look like 10.8.0.0/24, got {text:?}");
    let (net, prefix) = text.split_once('/').ok_or_else(bad)?;
    let net = net.parse().map_err(|_| bad())?;
    let prefix = prefix.parse().ok().filter(|p| *p <= 32).ok_or_else(bad)?;
    Ok(Subnet { net, prefix })
  }
}
