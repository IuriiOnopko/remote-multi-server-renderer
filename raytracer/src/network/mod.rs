// the final project's networking: render servers on other machines (behind WireGuard) and the
// render farm that splits an image between them

pub mod wire;     // compact binary form of scenes, cameras and pixels
pub mod protocol; // the messages and how they are framed on a socket
pub mod server;   // render server: scene once, then pixel arrays in, resolved pixels out
pub mod farm;     // client: sample tasks, task sizes, dropping queued tasks from slow servers
pub mod hub;      // a server on this machine whose work goes to a render server through the hub
pub mod delta;    // a scene as a patch of one a server already has, and the temp folder they're kept in
pub mod pack;     // a task's pixels sorted by position and deflated for the trip back
