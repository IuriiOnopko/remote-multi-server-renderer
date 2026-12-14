// the render server on every device: the hub calls it over wg0 and writes down what it hears

pub mod client;  // one HTTP call to a server's render server, its answer or why there isn't one
pub mod records; // servers_file: what each server last said, and when
pub mod farm;    // every call goes through here and gets written down. managed state
pub mod poll;    // asks every server for its status every poll_secs
