use std::error::Error;
use std::time::Duration;

use reqwest::Method; // nice package name
use rocket::http::Status;
use rocket::serde::Serialize;

use crate::network_objects::device_packets::Device;
use crate::network_objects::error_packet::ErrorPacket;
use crate::network_objects::json_message::JsonMessage;

// what comes back instead of the server's packet
#[derive(Debug)]
pub struct CallError {
  pub status: Status, // the server's own (404 no such job, ...), 502 can't reach it, 504 it took too long
  pub reason: String,
}

impl CallError {
  // false when the server answered, just not with what was asked for
  pub fn unreachable(&self) -> bool {
    self.status == Status::BadGateway || self.status == Status::GatewayTimeout
  }
}

// plain http: wireguard already encrypts it and only lets the two keys talk.
// one client for every server, it keeps connections open between calls
#[derive(Clone)]
pub struct Client {
  http: reqwest::Client,
  port: u16, // server_port
}

impl Client {
  pub fn new(port: u16) -> Client {
    let http = reqwest::Client::builder()
      .connect_timeout(Duration::from_secs(3)) // the tunnel is up or it isn't
      .timeout(Duration::from_secs(60))        // a big job's data takes a while
      .no_proxy()                              // straight into wg0
      .build()
      .expect("http client");
    Client { http, port }
  }

  // 10.21.0.x:7878
  pub fn address(&self, device: &Device) -> String {
    format!("{}:{}", device.address, self.port)
  }

  pub async fn get<R: JsonMessage>(&self, device: &Device, path: &str) -> Result<R, CallError> {
    self.call(device, Method::GET, path, None::<&()>).await
  }

  pub async fn post<P: JsonMessage, R: JsonMessage>(&self, device: &Device, path: &str, packet: &P)
    -> Result<R, CallError> {
    self.call(device, Method::POST, path, Some(packet)).await
  }

  pub async fn delete<R: JsonMessage>(&self, device: &Device, path: &str) -> Result<R, CallError> {
    self.call(device, Method::DELETE, path, None::<&()>).await
  }

  // a file's plain bytes, not a packet: the packet's id goes in X-Packet-Id. a big file gets 10 minutes
  pub async fn put_bytes<R: JsonMessage>(&self, device: &Device, path: &str, id: u64, bytes: Vec<u8>)
    -> Result<R, CallError> {
    let request = self.http.put(format!("http://{}{path}", self.address(device)))
      .header("X-Packet-Id", id.to_string())
      .timeout(Duration::from_secs(600))
      .body(bytes);
    self.send(device, request).await
  }

  // plain bytes back instead of a packet (a job's output), with the checksum the server put in
  // X-Checksum. the output of a big image gets 10 minutes, like a big file
  pub async fn get_bytes(&self, device: &Device, path: &str) -> Result<(Vec<u8>, Option<String>), CallError> {
    let address = self.address(device);
    let unreachable = |e: reqwest::Error| {
      let status = if e.is_timeout() { Status::GatewayTimeout } else { Status::BadGateway };
      CallError { status, reason: format!("can't reach {} at {address}: {}", device.name, why(&e)) }
    };

    let request = self.http.get(format!("http://{address}{path}")).timeout(Duration::from_secs(600));
    let response = request.send().await.map_err(unreachable)?;
    let status = response.status().as_u16();
    let sum = response.headers().get("X-Checksum").and_then(|v| v.to_str().ok()).map(String::from);
    let bytes = response.bytes().await.map_err(unreachable)?.to_vec();

    if (200..300).contains(&status) {
      Ok((bytes, sum))
    } else {
      let text = String::from_utf8_lossy(&bytes).into_owned();
      let reason = ErrorPacket::import_json(&text).map_or(text, |packet| packet.reason);
      Err(CallError { status: Status::new(status), reason: format!("{}: {reason}", device.name) })
    }
  }

  // packet -> JSON -> the server, its JSON -> the packet R. an error packet comes back as CallError
  async fn call<B: Serialize, R: JsonMessage>(&self, device: &Device, method: Method, path: &str, body: Option<&B>)
    -> Result<R, CallError> {
    let mut request = self.http.request(method, format!("http://{}{path}", self.address(device)));
    if let Some(body) = body {
      request = request.json(body);
    } // none for GET and DELETE, they send no packet

    self.send(device, request).await
  }

  // the request out, the server's JSON back as R
  async fn send<R: JsonMessage>(&self, device: &Device, request: reqwest::RequestBuilder) -> Result<R, CallError> {
    let address = self.address(device);
    let unreachable = |e: reqwest::Error| {
      let status = if e.is_timeout() { Status::GatewayTimeout } else { Status::BadGateway };
      CallError { status, reason: format!("can't reach {} at {address}: {}", device.name, why(&e)) }
    };

    let response = request.send().await.map_err(unreachable)?;
    let status = response.status().as_u16();
    let text = response.text().await.map_err(unreachable)?;

    if (200..300).contains(&status) {
      R::import_json(&text).map_err(|e| CallError {
        status: Status::BadGateway,
        reason: format!("{} answered with something odd: {e}", device.name),
      })
    } else {
      let reason = ErrorPacket::import_json(&text).map_or(text, |packet| packet.reason);
      Err(CallError { status: Status::new(status), reason: format!("{}: {reason}", device.name) })
    }
  }
}

// reqwest's own message is only "error sending request", the reason is further down
fn why(e: &dyn Error) -> String {
  let mut text = e.to_string();
  let mut source = e.source();

  while let Some(inner) = source {
    text += &format!(": {inner}");
    source = inner.source();
  }

  text
}
