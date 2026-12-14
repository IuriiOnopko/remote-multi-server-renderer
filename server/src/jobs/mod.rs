// what the hub sent: every job kept on disk, and run_command started on it

pub mod store;  // jobs_dir, a folder a job, loaded at launch and saved after every change
pub mod runner; // starts run_command on a job's data, writes down how it ended
