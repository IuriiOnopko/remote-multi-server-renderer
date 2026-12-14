use rocket::http::Header;

use crate::network_objects::file_packets::checksum;

// a finished job's output, the pixels the ray tracer wrote, going back as its plain bytes. it isn't a
// JSON packet, so its kind and id go in X-Packet-Kind and X-Packet-Id (like a Reply's), and the
// checksum of the bytes in X-Checksum, so whoever gets it can tell every byte came.
// the server crate reads this same file (server/src/network-objects/mod.rs)
#[derive(Responder)]
#[response(content_type = "binary")]
pub struct JobOutput {
  bytes: Vec<u8>,
  kind: Header<'static>,     // X-Packet-Kind: job_output
  id: Header<'static>,       // X-Packet-Id
  checksum: Header<'static>, // X-Checksum, fnv-1a 64 like a file's (file_packets.rs)
}

impl JobOutput {
  pub fn new(bytes: Vec<u8>, id: u64) -> Self {
    let checksum = Header::new("X-Checksum", checksum(&bytes));
    JobOutput { bytes, kind: Header::new("X-Packet-Kind", "job_output"), id: Header::new("X-Packet-Id", id.to_string()), checksum }
  }
}
