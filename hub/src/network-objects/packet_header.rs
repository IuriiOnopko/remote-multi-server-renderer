use rocket::serde::{Deserialize, Serialize};

// top of every packet, both ways
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(crate = "rocket::serde")]
pub struct PacketHeader {
  pub kind: String,   // what the packet is: "test", "test_reply", "error"
  pub sender: String, // who sent it
  pub id: u64,        // picked by the sender
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub reply_to: Option<u64>, // id of the packet this one answers, only on replies
}
