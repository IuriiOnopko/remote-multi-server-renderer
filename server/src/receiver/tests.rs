use std::path::PathBuf;
use std::time::{Duration, Instant};

use rocket::http::{Header, Status};
use rocket::local::blocking::{Client, LocalResponse};

use crate::network_objects::error_packet::ErrorPacket;
use crate::network_objects::file_packets::{FileList, FileReport, checksum};
use crate::network_objects::json_message::JsonMessage;
use crate::network_objects::packet_header::PacketHeader;
use crate::network_objects::server_packets::{JobData, JobReport, JobState, RunJob, ServerStatus};

const HUB: &str = "tcp:10.21.0.1:51000"; // The hub, reaching this server through wg0.
const OTHER: &str = "tcp:10.21.0.9:51000"; // Anyone else on the network, such as another render server.

/// The stand-in for the ray tracer from deploy/: it logs how many bytes of data it got, reports progress over
/// 400 pixels, and writes the data back out as its output.
const RENDER_JOB: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/deploy/render-job.sh");

/// A fresh jobs folder for each test, since the tests run in parallel. Its files folder is cleared too.
fn jobs_dir(test: &str) -> PathBuf {
  let path = std::env::temp_dir().join(format!("render-server-{}-{test}", std::process::id()));
  let _ = std::fs::remove_dir_all(&path);
  let _ = std::fs::remove_dir_all(files_dir(&path));
  path
}

/// The files folder that goes with a jobs folder, next to it.
fn files_dir(jobs_dir: &PathBuf) -> PathBuf {
  PathBuf::from(format!("{}-files", jobs_dir.display()))
}

/// The server as it runs on a render server called render-1, with the hub at 10.21.0.1 and `run_command` as the
/// program that renders a job.
fn render_server(dir: &PathBuf, run_command: &[&str]) -> Client {
  let figment = rocket::Config::figment()
    .merge(("server_name", "render-1"))
    .merge(("hub_address", "10.21.0.1"))
    .merge(("jobs_dir", dir))
    .merge(("files_dir", files_dir(dir)))
    .merge(("run_command", run_command));
  Client::tracked(crate::server(figment)).unwrap()
}

/// A header from the hub with packet id 7.
fn header(kind: &str) -> PacketHeader {
  PacketHeader { kind: kind.into(), sender: "hub".into(), id: 7, reply_to: None }
}

/// A job_data packet from the hub.
fn job_data(job: &str, data: &str) -> JobData {
  JobData { header: header("job_data"), job: job.into(), data: data.into() }
}

/// A run_job packet from the hub.
fn run_job(job: &str) -> RunJob {
  RunJob { header: header("run_job"), job: job.into() }
}

/// Parses a job report.
fn report_of(response: LocalResponse) -> JobReport {
  JobReport::import_json(&response.into_string().unwrap()).unwrap()
}

/// Parses the error packet the server sends back when a request fails.
fn error_of(response: LocalResponse) -> ErrorPacket {
  ErrorPacket::import_json(&response.into_string().unwrap()).unwrap()
}

/// Stores a job from the hub and returns the server's report.
fn store(client: &Client, job: &str, data: &str) -> JobReport {
  report_of(client.post("/jobs").remote(HUB).json(&job_data(job, data)).dispatch())
}

/// Asks for the job's report until it has stopped running, giving up after 10 seconds.
fn wait_for(client: &Client, job: &str) -> JobReport {
  let start = Instant::now();
  loop {
    let report = report_of(client.get(format!("/jobs/{job}")).remote(HUB).dispatch());
    if report.job.state != JobState::Running || start.elapsed() > Duration::from_secs(10) {
      return report;
    }
    std::thread::sleep(Duration::from_millis(100));
  }
}

/// A job from the hub is answered with job_stored under the server's own header, replying to the hub's packet.
/// Its data and its record are written to the job's folder.
#[test]
fn stored_job_is_on_disk() {
  let dir = jobs_dir("store");
  let client = render_server(&dir, &[RENDER_JOB]);
  let response = client.post("/jobs").remote(HUB).json(&job_data("frame-1", "a scene")).dispatch();

  assert_eq!(response.status(), Status::Ok);
  assert_eq!(response.headers().get_one("X-Packet-Kind"), Some("job_stored"));
  let report = report_of(response);
  assert_eq!(report.header.sender, "render-1");
  assert_eq!(report.header.reply_to, Some(7));
  assert_eq!(report.server, "render-1");
  assert_eq!(report.job.state, JobState::Stored);
  assert_eq!(report.job.bytes, 7);

  assert_eq!(std::fs::read_to_string(dir.join("frame-1/data")).unwrap(), "a scene");
  assert!(dir.join("frame-1/job.json").exists());
}

/// Running a stored job answers job_started at once. The job then finishes as done with exit code 0, its log
/// holds what the program printed, its progress ends at 400 of 400 pixels, and its output is on disk.
#[test]
fn job_runs_and_reports() {
  let dir = jobs_dir("run");
  let client = render_server(&dir, &[RENDER_JOB]);
  store(&client, "frame-1", "a scene");

  let response = client.post("/run").remote(HUB).json(&run_job("frame-1")).dispatch();
  assert_eq!(response.status(), Status::Ok);
  let started = report_of(response);
  assert_eq!(started.header.kind, "job_started");
  assert_eq!(started.job.state, JobState::Running);

  let done = wait_for(&client, "frame-1").job;
  assert_eq!(done.state, JobState::Done, "{done:?}");
  assert_eq!(done.exit_code, Some(0));
  assert!(done.log.contains("7 bytes"), "{}", done.log);
  assert!(done.output_bytes.unwrap() > 7);
  let progress = done.progress.unwrap();
  assert_eq!((progress.phase.as_str(), progress.done, progress.total, progress.percent), ("done", 400, 400, 100.0));
  assert!(std::fs::read_to_string(dir.join("frame-1/output")).unwrap().ends_with("a scene"));
}

/// A program that exits with an error leaves the job failed with its exit code.
#[test]
fn failing_job_is_failed() {
  let dir = jobs_dir("fail");
  let client = render_server(&dir, &["false"]);
  store(&client, "frame-1", "a scene");
  client.post("/run").remote(HUB).json(&run_job("frame-1")).dispatch();

  let job = wait_for(&client, "frame-1").job;
  assert_eq!(job.state, JobState::Failed);
  assert_eq!(job.exit_code, Some(1));
}

/// If the run command can't be started, `/run` answers 500 with an error naming the command.
#[test]
fn missing_binary_is_an_error() {
  let dir = jobs_dir("missing");
  let client = render_server(&dir, &["/no/such/raytracer"]);
  store(&client, "frame-1", "a scene");

  let response = client.post("/run").remote(HUB).json(&run_job("frame-1")).dispatch();
  assert_eq!(response.status(), Status::InternalServerError);
  assert!(error_of(response).reason.contains("can't run /no/such/raytracer"));
}

/// A running job can't be run again or replaced (409, and the error says how to remove it), but it can be
/// removed: the job is stopped, its folder is deleted, and the job is gone.
#[test]
fn running_job_stays_until_removed() {
  let dir = jobs_dir("running");
  let client = render_server(&dir, &["sh", "-c", "sleep 30", "sleep"]); // The data and output paths go to $1 and $2.
  store(&client, "frame-1", "a scene");
  client.post("/run").remote(HUB).json(&run_job("frame-1")).dispatch();

  let again = client.post("/run").remote(HUB).json(&run_job("frame-1")).dispatch();
  assert_eq!(again.status(), Status::Conflict);
  let replace = client.post("/jobs").remote(HUB).json(&job_data("frame-1", "another")).dispatch();
  assert_eq!(replace.status(), Status::Conflict);
  assert!(error_of(replace).reason.contains("DELETE /jobs/frame-1"));

  let response = client.delete("/jobs/frame-1").remote(HUB).dispatch();
  assert_eq!(response.status(), Status::Ok);
  let removed = report_of(response);
  assert_eq!(removed.header.kind, "job_removed");
  assert_eq!(removed.job.state, JobState::Running);
  assert!(!dir.join("frame-1").exists());
  assert_eq!(client.get("/jobs/frame-1").remote(HUB).dispatch().status(), Status::NotFound);
}

/// Progress and the log are visible while the job runs, not only after it ends: the job's report and the
/// server's status both show the program's latest progress.
#[test]
fn progress_shows_while_it_runs() {
  let dir = jobs_dir("progress");
  // Writes progress for a quarter of the pixels, then hangs. $1, $2 and $3 are the data, output and progress
  // files.
  let script = r#"echo '{"phase":"rendering","done":250,"total":1000,"rate":500.0,"threads":4}' > "$3"; echo 'rendering 25%'; sleep 30"#;
  let client = render_server(&dir, &["sh", "-c", script, "sh"]);
  store(&client, "frame-1", "a scene");
  client.post("/run").remote(HUB).json(&run_job("frame-1")).dispatch();

  let start = Instant::now();
  let mut job = report_of(client.get("/jobs/frame-1").remote(HUB).dispatch()).job;
  while job.progress.is_none() && start.elapsed() < Duration::from_secs(5) {
    std::thread::sleep(Duration::from_millis(50));
    job = report_of(client.get("/jobs/frame-1").remote(HUB).dispatch()).job;
  }
  assert_eq!(job.state, JobState::Running);
  let progress = job.progress.unwrap();
  assert_eq!((progress.phase.as_str(), progress.percent, progress.rate), ("rendering", 25.0, 500.0)); // The percent is worked out from done and total.
  assert_eq!((progress.eta, progress.threads), (None, Some(4)));
  assert_eq!(job.log, "rendering 25%"); // The log so far, before the job ends.

  let info = ServerStatus::import_json(&client.get("/status").remote(HUB).dispatch().into_string().unwrap()).unwrap().info;
  assert_eq!(info.jobs[0].progress.as_ref().map(|p| p.percent), Some(25.0));
  client.delete("/jobs/frame-1").remote(HUB).dispatch();
}

/// The server's status gives its name, its thread count and its jobs in name order.
#[test]
fn status_lists_the_jobs() {
  let dir = jobs_dir("status");
  let client = render_server(&dir, &[RENDER_JOB]);
  store(&client, "frame-1", "a");
  store(&client, "frame-2", "bb");

  let response = client.get("/status").remote(HUB).dispatch();
  assert_eq!(response.headers().get_one("X-Packet-Kind"), Some("server_status"));
  let info = ServerStatus::import_json(&response.into_string().unwrap()).unwrap().info;
  assert_eq!(info.name, "render-1");
  assert!(info.threads >= 1);
  assert_eq!(info.jobs.iter().map(|j| j.name.as_str()).collect::<Vec<_>>(), ["frame-1", "frame-2"]);
}

/// Jobs are kept on disk, so a new server started on the same folder still has them.
#[test]
fn jobs_survive_a_restart() {
  let dir = jobs_dir("restart");
  {
    let client = render_server(&dir, &[RENDER_JOB]);
    store(&client, "frame-1", "a scene");
  }
  let client = render_server(&dir, &[RENDER_JOB]);
  let report = report_of(client.get("/jobs/frame-1").remote(HUB).dispatch());
  assert_eq!(report.job.state, JobState::Stored);
  assert_eq!(report.job.bytes, 7);
}

/// Only the hub's address gets answers. Anyone else gets 403, and a refused job writes nothing to disk. `/ping`
/// answers the hub with the server's name.
#[test]
fn only_the_hub_gets_answers() {
  let dir = jobs_dir("hub-only");
  let client = render_server(&dir, &[RENDER_JOB]);

  let response = client.post("/jobs").remote(OTHER).json(&job_data("frame-1", "a scene")).dispatch();
  assert_eq!(response.status(), Status::Forbidden);
  assert_eq!(error_of(response).status, 403);
  assert_eq!(client.get("/status").remote(OTHER).dispatch().status(), Status::Forbidden);
  assert!(!dir.join("frame-1").exists());

  let ping = client.get("/ping").remote(HUB).dispatch().into_string().unwrap();
  assert_eq!(ping, "render-1 is up, you are 10.21.0.1\n");
}

/// Malformed requests are refused: a packet of the wrong kind (400, replying to its id), job names that aren't
/// plain names (400), running an unknown job (404), and a body that isn't JSON (400).
#[test]
fn bad_packets_are_refused() {
  let dir = jobs_dir("bad");
  let client = render_server(&dir, &[RENDER_JOB]);

  let mut wrong_kind = job_data("frame-1", "a scene");
  wrong_kind.header.kind = "run_job".into();
  let response = client.post("/jobs").remote(HUB).json(&wrong_kind).dispatch();
  assert_eq!(response.status(), Status::BadRequest);
  assert_eq!(error_of(response).header.reply_to, Some(7));

  for name in ["../escape", "a b", ""] {
    let response = client.post("/jobs").remote(HUB).json(&job_data(name, "x")).dispatch();
    assert_eq!(response.status(), Status::BadRequest, "{name:?}");
  }
  assert_eq!(client.get("/jobs/..").remote(HUB).dispatch().status(), Status::BadRequest);

  let response = client.post("/run").remote(HUB).json(&run_job("nope")).dispatch();
  assert_eq!(response.status(), Status::NotFound);
  assert_eq!(client.post("/jobs").remote(HUB).body("{").dispatch().status(), Status::BadRequest);
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
// Files: the hub uploads scene files with PUT /files/<name>, lists them with GET /files and removes them
// with DELETE /files/<name>.

/// The hub's upload of a file: the plain bytes in the body, packet id 9 in `X-Packet-Id`.
fn put_file<'c>(client: &'c Client, name: &str, bytes: &[u8]) -> LocalResponse<'c> {
  client.put(format!("/files/{name}")).remote(HUB).header(Header::new("X-Packet-Id", "9")).body(bytes).dispatch()
}

/// Parses a file report.
fn file_of(response: LocalResponse) -> FileReport {
  FileReport::import_json(&response.into_string().unwrap()).unwrap()
}

/// Asks for the file list as the hub.
fn list_of(client: &Client) -> FileList {
  FileList::import_json(&client.get("/files").remote(HUB).dispatch().into_string().unwrap()).unwrap()
}

/// When the upload is answered, the file is ready: the report is file_stored, replying to the hub's packet,
/// with the file's size and checksum. The file is on disk and shows in the file list and in the server's
/// status.
#[test]
fn file_is_ready_once_it_answers() {
  let dir = jobs_dir("file");
  let client = render_server(&dir, &[RENDER_JOB]);
  let response = put_file(&client, "vase.obj", b"v 0 0 0\n");

  assert_eq!(response.status(), Status::Ok);
  assert_eq!(response.headers().get_one("X-Packet-Kind"), Some("file_stored"));
  let report = file_of(response);
  assert_eq!((report.header.reply_to, report.server.as_str()), (Some(9), "render-1"));
  let file = report.file;
  assert!(file.ready);
  assert_eq!((file.name.as_str(), file.bytes), ("vase.obj", 8));
  assert_eq!(file.checksum, Some(checksum(b"v 0 0 0\n"))); // The same checksum the hub works out on its side.
  assert_eq!(std::fs::read(files_dir(&dir).join("vase.obj")).unwrap(), b"v 0 0 0\n");

  let list = list_of(&client);
  assert_eq!(list.header.kind, "file_list");
  assert_eq!(list.files, [file.clone()]);
  let info = ServerStatus::import_json(&client.get("/status").remote(HUB).dispatch().into_string().unwrap()).unwrap().info;
  assert_eq!(info.files, [file]);
}

/// Uploading a name again replaces the file. Removing it answers file_removed with its last record and deletes
/// it, and removing it a second time gets 404.
#[test]
fn file_is_replaced_then_removed() {
  let dir = jobs_dir("file-replace");
  let client = render_server(&dir, &[RENDER_JOB]);
  put_file(&client, "table.obj", b"one");
  let file = file_of(put_file(&client, "table.obj", b"two!")).file;
  assert_eq!((file.bytes, &file.checksum), (4, &Some(checksum(b"two!"))));
  assert_eq!(list_of(&client).files.len(), 1);

  let response = client.delete("/files/table.obj").remote(HUB).dispatch();
  assert_eq!(response.headers().get_one("X-Packet-Kind"), Some("file_removed"));
  assert_eq!(file_of(response).file, file);
  assert!(!files_dir(&dir).join("table.obj").exists());
  assert!(list_of(&client).files.is_empty());
  assert_eq!(client.delete("/files/table.obj").remote(HUB).dispatch().status(), Status::NotFound);
}

/// A file over the size limit gets 413 and leaves nothing behind, so the same name can be uploaded again at
/// once. Names that aren't plain file names get 400, and uploads from anyone but the hub get 403.
#[test]
fn too_big_or_badly_named_files_are_refused() {
  let dir = jobs_dir("file-bad");
  let figment = rocket::Config::figment()
    .merge(("server_name", "render-1"))
    .merge(("hub_address", "10.21.0.1"))
    .merge(("jobs_dir", &dir))
    .merge(("files_dir", files_dir(&dir)))
    .merge(("run_command", [RENDER_JOB]))
    .merge(("limits.file", 16));
  let client = Client::tracked(crate::server(figment)).unwrap();

  let response = put_file(&client, "big.blend", &[7; 17]);
  assert_eq!(response.status(), Status::PayloadTooLarge);
  assert_eq!(error_of(response).header.reply_to, Some(9));
  assert_eq!(std::fs::read_dir(files_dir(&dir)).unwrap().count(), 0); // Its part file was removed too.
  assert_eq!(put_file(&client, "big.blend", &[7; 16]).status(), Status::Ok); // The name isn't stuck as arriving.

  for name in [".hidden", "a%20b.obj", "..."] {
    assert_eq!(put_file(&client, name, b"x").status(), Status::BadRequest, "{name}");
  }
  let response = client.put("/files/vase.obj").remote(OTHER).body("x").dispatch();
  assert_eq!(response.status(), Status::Forbidden);
}

/// Files are kept on disk, so a restarted server lists them again with their checksums. A part file left by an
/// upload the restart cut off is deleted.
#[test]
fn files_survive_a_restart() {
  let dir = jobs_dir("file-restart");
  let file = {
    let client = render_server(&dir, &[RENDER_JOB]);
    file_of(put_file(&client, "vase.obj", b"v 1 2 3\n")).file
  };
  std::fs::write(files_dir(&dir).join(".backdrop.obj.4.part"), "half of it").unwrap(); // An upload cut off by the restart.

  let client = render_server(&dir, &[RENDER_JOB]);
  let files = list_of(&client).files;
  assert_eq!(files.len(), 1);
  assert_eq!((&files[0].name, files[0].bytes, &files[0].checksum, files[0].ready), (&file.name, 8, &file.checksum, true));
  assert!(!files_dir(&dir).join(".backdrop.obj.4.part").exists());
}

/// The run command finds uploaded files through `$RENDER_FILES`.
#[test]
fn run_command_finds_the_files() {
  let dir = jobs_dir("file-run");
  let client = render_server(&dir, &["sh", "-c", r#"cat "$RENDER_FILES/scene.txt" > "$2""#, "sh"]);
  put_file(&client, "scene.txt", b"from a file");
  store(&client, "frame-1", "{}");
  client.post("/run").remote(HUB).json(&run_job("frame-1")).dispatch();

  let job = wait_for(&client, "frame-1").job;
  assert_eq!(job.state, JobState::Done, "{job:?}");
  assert_eq!(std::fs::read_to_string(dir.join("frame-1/output")).unwrap(), "from a file");
}

// ---- A finished job's output, which the hub fetches with GET /jobs/<name>/output. ----

/// A job's output can be fetched once the job is done: before it runs the server answers 409. Afterwards the
/// output comes back as job_output, byte for byte, with its checksum in `X-Checksum`.
#[test]
fn output_comes_back_once_its_done() {
  let dir = jobs_dir("output");
  let client = render_server(&dir, &[RENDER_JOB]);
  store(&client, "frame-1", "a scene");
  let response = client.get("/jobs/frame-1/output").remote(HUB).dispatch();
  assert_eq!(response.status(), Status::Conflict); // Stored, but not run yet.
  assert!(error_of(response).reason.contains("frame-1 is stored"));

  client.post("/run").remote(HUB).json(&run_job("frame-1")).dispatch();
  assert_eq!(wait_for(&client, "frame-1").job.state, JobState::Done);
  let response = client.get("/jobs/frame-1/output").remote(HUB).dispatch();
  assert_eq!(response.status(), Status::Ok);
  assert_eq!(response.headers().get_one("X-Packet-Kind"), Some("job_output"));
  let sum = response.headers().get_one("X-Checksum").unwrap().to_string();
  let bytes = response.into_bytes().unwrap();
  assert_eq!(bytes, std::fs::read(dir.join("frame-1/output")).unwrap());
  assert_eq!(sum, checksum(&bytes));
}

/// No output for a failed job (409), an unknown job (404), a job name that isn't a plain name (400), or anyone
/// but the hub (403).
#[test]
fn output_of_a_failed_or_missing_job_is_refused() {
  let dir = jobs_dir("output-failed");
  let client = render_server(&dir, &["false"]);
  store(&client, "frame-1", "a scene");
  client.post("/run").remote(HUB).json(&run_job("frame-1")).dispatch();
  assert_eq!(wait_for(&client, "frame-1").job.state, JobState::Failed);

  assert_eq!(client.get("/jobs/frame-1/output").remote(HUB).dispatch().status(), Status::Conflict);
  assert_eq!(client.get("/jobs/frame-2/output").remote(HUB).dispatch().status(), Status::NotFound);
  assert_eq!(client.get("/jobs/frame.1/output").remote(HUB).dispatch().status(), Status::BadRequest);
  assert_eq!(client.get("/jobs/frame-1/output").remote(OTHER).dispatch().status(), Status::Forbidden);
}
