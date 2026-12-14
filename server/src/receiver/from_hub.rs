use std::net::IpAddr;

use rocket::http::Status;
use rocket::request::{FromRequest, Outcome, Request};

use crate::receiver::config::ServerConfig;

// request guard: lets a request through only if it came from hub_address.
// the hub is the one peer on this server's wg0 (AllowedIPs = 10.21.0.1/32), so wireguard lets
// 10.21.0.1 in only with the hub's key
pub struct FromHub(pub IpAddr);

#[rocket::async_trait]
impl<'r> FromRequest<'r> for FromHub {
  type Error = &'static str;

  async fn from_request(req: &'r Request<'_>) -> Outcome<Self, Self::Error> {
    let Some(config) = req.rocket().state::<ServerConfig>() else {
      return Outcome::Error((Status::InternalServerError, "no server config"));
    };

    // remote() and not client_ip(): client_ip() believes an X-Real-IP header, which anyone can write
    match req.remote().and_then(|r| r.ip()).map(|ip| ip.to_canonical()) {
      Some(ip) if ip == config.hub_address => Outcome::Success(FromHub(ip)),
      _ => Outcome::Error((Status::Forbidden, "not the hub")),
    }
  }
}
