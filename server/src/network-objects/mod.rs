// what the hub and the render servers send each other, all of it JSON.
// these are the hub's own files, so both ends always read and write the same packets

#[path = "../../../hub/src/network-objects/packet_header.rs"]
pub mod packet_header;  // the "headers" at the top of every packet
#[path = "../../../hub/src/network-objects/json_message.rs"]
pub mod json_message;   // export / import, every packet has it
#[path = "../../../hub/src/network-objects/error_packet.rs"]
pub mod error_packet;   // sent back instead when something goes wrong
#[path = "../../../hub/src/network-objects/server_packets.rs"]
pub mod server_packets; // jobs and status
#[path = "../../../hub/src/network-objects/file_packets.rs"]
pub mod file_packets;   // models, textures, .blend files passed on through the hub
#[path = "../../../hub/src/network-objects/job_output.rs"]
pub mod job_output;     // a finished job's output, its plain bytes back to the hub
