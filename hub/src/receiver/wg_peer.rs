use std::net::IpAddr;

use rocket::http::Status;
use rocket::request::{FromRequest, Outcome, Request};

use crate::receiver::config::HubConfig;

// request guard: lets a request through only if the other end of the socket is inside wg_subnet.
// wireguard only lets a packet out of wg0 with a source address the sending peer's key owns
// (AllowedIPs in wg0.conf), so a 10.8.0.x address here means that peer's key
pub struct WgPeer(pub IpAddr);

#[rocket::async_trait]
impl<'r> FromRequest<'r> for WgPeer {
  type Error = &'static str;

  async fn from_request(req: &'r Request<'_>) -> Outcome<Self, Self::Error> {
    let Some(config) = req.rocket().state::<HubConfig>() else {
      return Outcome::Error((Status::InternalServerError, "no hub config"));
    };

    // remote() and not client_ip(): client_ip() believes an X-Real-IP header, which anyone can write
    match req.remote().and_then(|r| r.ip()) {
      Some(ip) if config.wg_subnet.contains(ip) => Outcome::Success(WgPeer(ip)),
      _ => Outcome::Error((Status::Forbidden, "not a WireGuard peer")),
    }
  }
}
