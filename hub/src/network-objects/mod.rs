// what is sent to and from the hub, all of it JSON

pub mod packet_header; // the "headers" at the top of every packet
pub mod json_message;  // export / import, every packet has it
pub mod test_packet;   // test message in, test reply out
pub mod error_packet;  // sent back instead when something goes wrong
pub mod device_packets; // AddDevice and friends: the servers the hub links to
pub mod server_packets; // jobs and status, what the hub and a render server say (the server crate reads it too)
pub mod server_list;    // what the hub knows about each render server, for your devices
pub mod file_packets;   // files passed on to a render server, and what it says about them (the server crate reads it too)
pub mod job_output;     // a finished job's output, its plain bytes back (the server crate reads it too)
pub mod file_broadcast; // one file for every render server at once, and how each one took it
