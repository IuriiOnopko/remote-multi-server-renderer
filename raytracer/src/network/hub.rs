use std::collections::{HashMap, VecDeque};
use std::error::Error;
use std::io::{self, BufReader, Read};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::blocking::{Client, RequestBuilder, Response};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::job::spec::hex;
use crate::network::delta::{self, Store};
use crate::network::protocol::{KEEP, MAX_N, MAX_PIXELS, Msg, VERSION, invalid, read_msg, write_msg};
use crate::network::wire::Writer;
use crate::scenes;

// the render servers behind the hub (final-project/hub, final-project/server) as servers the
// farm can use. each one gets a relay on this machine that speaks the farm's own protocol (protocol.rs),
// so farm.rs's plan works on it unchanged: the scene goes to the render server once, as a file; every
// task becomes one of its jobs, which `raytracer job` renders (job/run.rs); the pixels come back as
// that job's output. only the hub is called from here, at its WireGuard address (10.20.0.1:8000)

const PORT: u16 = 8000;                            // the hub's, used when an address has no port
const POLL: Duration = Duration::from_millis(20);  // how often a running job is asked about
const SENDER: &str = "raytracer";                  // sender in every packet

// tasks waiting or rendering in this machine's relays: the load they report, like server.rs's
static LOAD: AtomicU32 = AtomicU32::new(0);
// packet ids, and a number for every connection, so no two jobs on a render server share a name
static NEXT: AtomicU64 = AtomicU64::new(1);

fn next() -> u64 {
  NEXT.fetch_add(1, Ordering::Relaxed)
}

// job removals still on their way to the hub, waited for before the program ends (finish)
static REMOVING: AtomicU32 = AtomicU32::new(0);

// waits a few seconds at most for the relays' last removals, or the last job of every render server stays there
pub fn finish() {
  let deadline = Instant::now() + Duration::from_secs(3);
  while REMOVING.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
    thread::sleep(Duration::from_millis(10));
  }
}

// ---- the hub's packets, only the fields used here (hub/src/network-objects/) ----

#[derive(Serialize)]
struct Header {
  kind: &'static str,
  sender: &'static str,
  id: u64,
}

fn header(kind: &'static str) -> Header {
  Header { kind, sender: SENDER, id: next() }
}

#[derive(Serialize)]
struct JobData<'a> {
  header: Header,
  job: &'a str,
  data: &'a str,
}

#[derive(Serialize)]
struct RunJob<'a> {
  header: Header,
  job: &'a str,
}

#[derive(Deserialize)]
struct ServerList {
  servers: Vec<Record>,
}

// what the hub knows about one render server (reachable or not, the relay asks again when it's used)
#[derive(Deserialize)]
pub struct Record {
  pub name: String,
  pub info: Option<Info>,
}

#[derive(Deserialize)]
pub struct Info {
  pub threads: u32,
}

#[derive(Deserialize)]
struct FileList {
  files: Vec<StoredFile>,
}

#[derive(Deserialize)]
struct StoredFile {
  name: String,
  checksum: Option<String>,
  ready: bool,
}

#[derive(Deserialize)]
struct JobReport {
  job: JobInfo,
}

#[derive(Deserialize)]
struct JobInfo {
  state: String, // stored, running, done, failed
  exit_code: Option<i32>,
  progress: Option<Progress>,
  #[serde(default)]
  log: String,
}

// the job's progress file as the server passes it on (job/progress.rs)
#[derive(Deserialize)]
struct Progress {
  done: u64,
  #[serde(default)]
  secs: f32,
  #[serde(default)]
  rate: f32, // pixels a second while rendering
}

#[derive(Deserialize)]
struct ErrorPacket {
  reason: String,
}

// the hub's answer to PUT /servers/files/<file>: how it went on each render server
#[derive(Deserialize)]
struct Broadcast {
  servers: Vec<Delivery>,
}

#[derive(Deserialize)]
struct Delivery {
  server: String,
  reason: Option<String>, // why it isn't there
}

// ---- calling the hub ----

// the hub's routes, blocking calls
pub struct Hub {
  http: Client,
  pub base: String, // http://10.20.0.1:8000
  sent: Mutex<HashMap<String, Arc<Mutex<Option<Vec<String>>>>>>, // file -> the servers it went to at once (share)
}

impl Hub {
  pub fn new(addr: &str) -> Result<Hub, String> {
    let addr = addr.trim_start_matches("http://").trim_end_matches('/');
    let has_port = addr.rsplit_once(':').is_some_and(|(_, port)| port.parse::<u16>().is_ok());
    let base = if has_port { format!("http://{addr}") } else { format!("http://{addr}:{PORT}") };
    let http = Client::builder()
      .connect_timeout(Duration::from_secs(3)) // the tunnel is up or it isn't
      .timeout(Duration::from_secs(600))       // a big scene file or output takes a while
      .no_proxy()                              // straight into the tunnel
      .build()
      .map_err(|e| e.to_string())?;
    Ok(Hub { http, base, sent: Mutex::default() })
  }

  // the response, or why there isn't one: the hub's error packet says it (its own, or the server's)
  fn call(&self, request: RequestBuilder) -> Result<Response, String> {
    let response = request.send().map_err(|e| format!("can't reach the hub at {}: {}", self.base, why(&e)))?;
    if response.status().is_success() {
      return Ok(response);
    }
    let status = response.status().as_u16();
    let text = response.text().unwrap_or_default();
    let reason = serde_json::from_str::<ErrorPacket>(&text).map_or(text, |packet| packet.reason);
    Err(format!("{status} {reason}"))
  }

  fn json<R: DeserializeOwned>(&self, request: RequestBuilder) -> Result<R, String> {
    let text = self.call(request)?.text().map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| format!("the hub answered with something odd: {e}"))
  }

  fn post<P: Serialize>(&self, path: &str, packet: &P) -> Result<JobReport, String> {
    let body = serde_json::to_string(packet).map_err(|e| e.to_string())?;
    self.json(self.http.post(format!("{}{path}", self.base)).header("Content-Type", "application/json").body(body))
  }

  // GET /servers: every render server the hub knows, each one asked for its status just now
  pub fn servers(&self) -> Result<Vec<Record>, String> {
    Ok(self.json::<ServerList>(self.http.get(format!("{}/servers", self.base)))?.servers)
  }

  // GET /servers/<name>/files: what one render server has, which is also whether it can be reached
  fn files(&self, server: &str) -> Result<Vec<StoredFile>, String> {
    Ok(self.json::<FileList>(self.http.get(format!("{}/servers/{server}/files", self.base)))?.files)
  }

  // PUT /servers/<name>/files/<file>: the hub only answers once the file is there whole
  fn put_file(&self, server: &str, file: &str, bytes: Vec<u8>) -> Result<(), String> {
    let url = format!("{}/servers/{server}/files/{file}", self.base);
    self.call(self.http.put(url).header("X-Packet-Id", next().to_string()).body(bytes)).map(|_| ())
  }

  // PUT /servers/files/<file>: the hub passes it on to every render server at once. back come
  // the servers that have it now, or none from a hub without that route yet (it answers 404)
  fn put_file_to_all(&self, file: &str, bytes: Vec<u8>) -> Result<Option<Vec<String>>, String> {
    let url = format!("{}/servers/files/{file}", self.base);
    match self.json::<Broadcast>(self.http.put(url).header("X-Packet-Id", next().to_string()).body(bytes)) {
      Ok(sent) => Ok(Some(sent.servers.into_iter().filter(|d| d.reason.is_none()).map(|d| d.server).collect())),
      Err(e) if e.starts_with("404 ") => Ok(None),
      Err(e) => Err(e),
    }
  }

  // a file one relay's render server needs (a scene, a patch). the first relay to need it sends
  // it to the hub once, for every render server, and the others wait for that, then look whether theirs
  // got it. one that didn't, or a hub without that route, gets the file sent to it alone
  fn share(&self, server: &str, file: &str, bytes: &[u8]) -> Result<(), String> {
    let slot = self.sent.lock().unwrap().entry(file.to_string()).or_default().clone();
    let through = {
      let mut sent = slot.lock().unwrap();
      if sent.is_none() {
        let servers = self.put_file_to_all(file, bytes.to_vec()).ok().flatten().unwrap_or_default();
        if !servers.is_empty() {
          println!("{file}: {} through the hub to {}", size(bytes.len()), servers.join(", "));
        }
        *sent = Some(servers);
      }
      sent.as_ref().is_some_and(|servers| servers.iter().any(|s| s == server))
    };
    if !through {
      self.put_file(server, file, bytes.to_vec())?;
      println!("{file}: {} through the hub to {server}", size(bytes.len()));
    }
    Ok(())
  }

  fn remove(&self, server: &str, job: &str) {
    let _ = self.call(self.http.delete(format!("{}/servers/{server}/jobs/{job}", self.base)));
  }

  // one job on a render server: stored, run, asked about until it ends, then its output. back come the
  // output and the seconds it rendered for (compute time, like server.rs's, so the network isn't in it)
  fn render(&self, server: &str, job: &str, data: &str, stop: &dyn Fn() -> bool) -> Result<(Vec<u8>, f32), String> {
    self.post(&format!("/servers/{server}/jobs"), &JobData { header: header("job_data"), job, data })?;
    self.post(&format!("/servers/{server}/run"), &RunJob { header: header("run_job"), job })?;
    let began = Instant::now();
    let report = loop {
      thread::sleep(POLL);
      if stop() {
        return Err("the farm let go of this server".into());
      }
      let report: JobReport = self.json(self.http.get(format!("{}/servers/{server}/jobs/{job}", self.base)))?;
      if report.job.state != "running" {
        break report.job;
      }
    };
    if report.state != "done" {
      let last = report.log.lines().last().unwrap_or("nothing in its log");
      return Err(format!("{job} {} with exit code {:?}: {last}", report.state, report.exit_code));
    }

    let response = self.call(self.http.get(format!("{}/servers/{server}/jobs/{job}/output", self.base)))?;
    let sent = response.headers().get("X-Checksum").and_then(|v| v.to_str().ok()).map(String::from);
    let bytes = response.bytes().map_err(|e| e.to_string())?.to_vec();
    if sent.as_deref() != Some(checksum(&bytes).as_str()) {
      return Err(format!("{job}'s output came back broken"));
    }
    let secs = match report.progress {
      Some(p) if p.rate > 0.0 => p.done as f32 / p.rate,
      Some(p) if p.secs > 0.0 => p.secs,
      _ => began.elapsed().as_secs_f32(),
    };
    Ok((bytes, secs))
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

// 412 -> "412 bytes", 1700000 -> "1.6 MB"
fn size(n: usize) -> String {
  match n {
    n if n >= 1 << 20 => format!("{:.1} MB", n as f64 / (1 << 20) as f64),
    n if n >= 1 << 10 => format!("{:.1} KB", n as f64 / (1 << 10) as f64),
    n => format!("{n} bytes"),
  }
}

// fnv-1a, 64 bits, as 16 hex digits: the hub's and the render server's checksum (file_packets.rs)
pub fn checksum(bytes: &[u8]) -> String {
  let mut sum: u64 = 0xcbf2_9ce4_8422_2325;
  for &b in bytes {
    sum = (sum ^ b as u64).wrapping_mul(0x0100_0000_01b3);
  }
  format!("{sum:016x}")
}

// ---- the relays ----

// a relay for every render server the hub knows. back come "name=address" for Farm::start
pub fn relays(addr: &str) -> Result<Vec<String>, String> {
  let hub = Arc::new(Hub::new(addr)?);
  let records = hub.servers()?;
  if records.is_empty() {
    eprintln!("the hub at {} has no render servers yet (hub/scripts/connect-server.sh adds one)", hub.base);
  }
  records.into_iter().map(|record| {
    let name = record.name.clone();
    let relay = spawn(hub.clone(), record).map_err(|e| format!("can't start a relay for {name}: {e}"))?;
    Ok(format!("{name}={relay}"))
  }).collect()
}

// the relay for one render server, on a free port of this machine, in the background
pub fn spawn(hub: Arc<Hub>, record: Record) -> io::Result<SocketAddr> {
  let listener = TcpListener::bind("127.0.0.1:0")?;
  let bound = listener.local_addr()?;
  let threads = record.info.map_or(0, |info| info.threads);
  thread::spawn(move || {
    for stream in listener.incoming() {
      let Ok(stream) = stream else { continue };
      let (hub, server) = (hub.clone(), record.name.clone());
      thread::spawn(move || handle(stream, hub, server, threads));
    }
  });
  Ok(bound)
}

// a job as the relay keeps it: where its scene is on the render server, and the rest of a task's job file
struct RelayJob {
  scene_file: String,
  patch_files: Vec<String>, // applied to the scene file in order (job/spec.rs)
  camera: String, // Camera::encode in hex
  width: u32,
  height: u32,
  n: u32,
  seed: u64,
}

enum Work {
  Task { job: u32, task: u32, start: u32, count: u32 },
  Probe { size: u32 },
}

struct Queue {
  work: VecDeque<Work>,
  closed: bool, // the farm is gone, the worker can stop
}

// what one farm connection's reader and worker share
struct Connection {
  hub: Arc<Hub>,
  server: String,  // the render server's name on the hub
  threads: u32,
  session: String, // the start of every job name this connection makes
  queue: Mutex<Queue>,
  wake: Condvar,
  out: Mutex<TcpStream>,
  jobs: Mutex<VecDeque<(u32, Arc<RelayJob>)>>,
}

// one farm connection: Hello, then the same messages a render server gets (server.rs)
fn handle(stream: TcpStream, hub: Arc<Hub>, server: String, threads: u32) -> io::Result<()> {
  stream.set_nodelay(true)?;
  let closer = stream.try_clone()?;
  let mut input = BufReader::new(stream.try_clone()?);
  let mut out = stream;
  match read_msg(&mut input)? {
    Msg::Hello { version } if version == VERSION => {}
    Msg::Hello { version } => return Err(invalid(format!("client is version {version}, this relay is {VERSION}"))),
    _ => return Err(invalid("expected Hello first")),
  }

  // can the hub reach it now, and which files does it have
  let files = match hub.files(&server) {
    Ok(files) => files,
    Err(e) => return write_msg(&mut out, &Msg::Error { text: format!("{server} through the hub: {e}") }),
  };
  let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
  let conn = Arc::new(Connection {
    hub,
    server,
    threads,
    session: format!("rt{secs:x}{:x}-{}", std::process::id(), next()),
    queue: Mutex::new(Queue { work: VecDeque::new(), closed: false }),
    wake: Condvar::new(),
    out: Mutex::new(out),
    jobs: Mutex::new(VecDeque::new()),
  });
  send(&conn, &Msg::Welcome { version: VERSION, threads })?;

  let worker = {
    let conn = conn.clone();
    thread::spawn(move || work(&conn))
  };
  let result = take_messages(&conn, &mut input, files);

  // the farm is gone (or broke the rules): what's queued isn't wanted, the job running is stopped
  {
    let mut queue = conn.queue.lock().unwrap();
    let tasks = queue.work.iter().filter(|w| matches!(w, Work::Task { .. })).count();
    LOAD.fetch_sub(tasks as u32, Ordering::Relaxed);
    queue.work.clear();
    queue.closed = true;
  }
  conn.wake.notify_all();
  closer.shutdown(Shutdown::Both).ok();
  worker.join().ok();
  result
}

fn send(conn: &Connection, msg: &Msg) -> io::Result<()> {
  write_msg(&mut *conn.out.lock().unwrap(), msg)
}

// the reader: scenes go to the render server, jobs are kept, tasks go in the queue, drops come out of it
fn take_messages(conn: &Connection, input: &mut impl Read, mut files: Vec<StoredFile>) -> io::Result<()> {
  let mut scenes: VecDeque<(u64, Recipe)> = VecDeque::new(); // scene id -> how it's made on the render server
  loop {
    let msg = match read_msg(input) {
      Ok(msg) => msg,
      Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()), // the farm hung up
      Err(e) => return Err(e),
    };

    match msg {
      // "scene sent once": a file on the render server, unless the same bytes are there already
      // or the farm's patch for it, if the server has that patch's base (scene_recipe)
      Msg::Scene { id, bytes } => match scene_recipe(conn, &mut files, id, &bytes) {
        Ok(recipe) => keep(&mut scenes, id, recipe),
        Err(e) => send(conn, &Msg::Error { text: format!("scene {id:x}: {e}") })?,
      },

      // a patch of a scene the render server has: one more patch file for its jobs
      Msg::Patch { id, base, bytes } => match patch_recipe(conn, &mut files, &mut scenes, id, base, &bytes) {
        Ok(recipe) => keep(&mut scenes, id, recipe),
        Err(e) => send(conn, &Msg::Error { text: format!("patch {id:x}: {e}") })?,
      },

      Msg::Job { id, scene, camera, width, height, n, seed } => {
        let file = scenes.iter().find(|(s, _)| *s == scene).map(|(_, f)| f.clone());
        match (file, check_size(width, height, n)) {
          (Some(recipe), Ok(())) => {
            let mut w = Writer::new();
            camera.encode(&mut w);
            let (scene_file, patch_files) = (recipe.scene_file, recipe.patch_files);
            let job = RelayJob { scene_file, patch_files, camera: hex(&w.bytes), width, height, n, seed };
            keep(&mut conn.jobs.lock().unwrap(), id, Arc::new(job));
          }
          (None, _) => send(conn, &Msg::Error { text: format!("job {id}: no scene {scene:x}") })?,
          (_, Err(e)) => send(conn, &Msg::Error { text: format!("job {id}: {e}") })?,
        }
      }

      Msg::Task { job, task, start, count } => {
        LOAD.fetch_add(1, Ordering::Relaxed);
        conn.queue.lock().unwrap().work.push_back(Work::Task { job, task, start, count });
        conn.wake.notify_one();
      }

      // only tasks still waiting can go, the one on the render server finishes
      Msg::Drop { job, tasks } => {
        let mut dropped = Vec::new();
        conn.queue.lock().unwrap().work.retain(|w| match w {
          Work::Task { job: j, task, .. } if *j == job && tasks.contains(task) => {
            dropped.push(*task);
            false
          }
          _ => true,
        });
        LOAD.fetch_sub(dropped.len() as u32, Ordering::Relaxed);
        send(conn, &Msg::Dropped { job, tasks: dropped })?;
      }

      // front of the queue, so the answer isn't held up by the tasks waiting
      Msg::Probe { size } => {
        conn.queue.lock().unwrap().work.push_front(Work::Probe { size });
        conn.wake.notify_one();
      }

      _ => return Err(invalid("a client can't send that")),
    }
  }
}

// how a scene is made on the render server: its scene file, then patch files applied in order
#[derive(Clone)]
struct Recipe {
  scene_file: String,
  patch_files: Vec<String>,
}

// the render server has this file, with these bytes
fn has(files: &[StoredFile], name: &str, sum: &str) -> bool {
  files.iter().any(|f| f.name == name && f.ready && f.checksum.as_deref() == Some(sum))
}

// a file onto the render server unless it's there already (Hub::share), noted in files
fn deliver(conn: &Connection, files: &mut Vec<StoredFile>, name: &str, bytes: &[u8]) -> Result<(), String> {
  let sum = checksum(bytes);
  if !has(files, name, &sum) {
    conn.hub.share(&conn.server, name, bytes)?;
    files.retain(|f| f.name != name);
    files.push(StoredFile { name: name.to_string(), checksum: Some(sum), ready: true });
  }
  Ok(())
}

// a whole scene from the farm: the render server has it already, or gets the farm's patch for it
// (the store, delta.rs) when it has that patch's base from before, or else the whole scene
fn scene_recipe(conn: &Connection, files: &mut Vec<StoredFile>, id: u64, bytes: &[u8]) -> Result<Recipe, String> {
  let name = format!("scene-{id:016x}.bin");
  if !has(files, &name, &checksum(bytes)) {
    if let Some(patch) = Store::open().patch(id) {
      let sums = delta::sums(&patch).ok().filter(|&(_, made)| made == delta::fnv(bytes));
      let base = sums.and_then(|(base, _)| {
        let sum = format!("{base:016x}");
        files.iter().find(|f| f.ready && f.name.starts_with("scene-") && f.checksum.as_deref() == Some(sum.as_str()))
      });
      if let Some(scene_file) = base.map(|f| f.name.clone()) {
        let patch_file = format!("patch-{id:016x}.bin");
        deliver(conn, files, &patch_file, &patch)?;
        return Ok(Recipe { scene_file, patch_files: vec![patch_file] });
      }
    }
  }
  deliver(conn, files, &name, bytes)?;
  Ok(Recipe { scene_file: name, patch_files: Vec::new() })
}

// a patch of a scene this relay's server has (farm.rs sends one when its copy of this list has
// the base): the base's recipe and one more patch file. the base moves to the back first, as in server.rs
fn patch_recipe(conn: &Connection, files: &mut Vec<StoredFile>, scenes: &mut VecDeque<(u64, Recipe)>, id: u64, base: u64,
  patch: &[u8]) -> Result<Recipe, String> {
  let found = scenes.iter().find(|(s, _)| *s == base).map(|(_, r)| r.clone());
  let mut recipe = found.ok_or(format!("no scene {base:x}"))?;
  touch(scenes, base);
  // the whole scene may be there already, from an earlier run
  let name = format!("scene-{id:016x}.bin");
  if delta::sums(patch).is_ok_and(|(_, made)| has(files, &name, &format!("{made:016x}"))) {
    return Ok(Recipe { scene_file: name, patch_files: Vec::new() });
  }
  let patch_file = format!("patch-{id:016x}.bin");
  deliver(conn, files, &patch_file, patch)?;
  recipe.patch_files.push(patch_file);
  Ok(recipe)
}

// moves an entry to the back, as if it had just come (as in server.rs)
fn touch<K: PartialEq, T>(list: &mut VecDeque<(K, T)>, id: K) {
  if let Some(entry) = list.iter().position(|(k, _)| *k == id).and_then(|i| list.remove(i)) {
    list.push_back(entry);
  }
}

// adds (id, value), replacing an old one with that id, and forgets the oldest past KEEP (as server.rs)
fn keep<K: PartialEq, T>(list: &mut VecDeque<(K, T)>, id: K, value: T) {
  list.retain(|(k, _)| *k != id);
  list.push_back((id, value));
  if list.len() > KEEP {
    list.pop_front();
  }
}

// as server.rs
fn check_size(width: u32, height: u32, n: u32) -> Result<(), String> {
  if width == 0 || height == 0 || width as u64 * height as u64 > MAX_PIXELS as u64 {
    return Err(format!("{width} x {height} pixels is too big"));
  }
  if n == 0 || n > MAX_N {
    return Err(format!("{n} x {n} samples per pixel is too many"));
  }
  Ok(())
}

fn stopped(conn: &Connection) -> bool {
  conn.queue.lock().unwrap().closed
}

// the worker: one item at a time, each a job on the render server, which renders it on all its cores.
// the job is removed once the answer is out, so it never holds up the next one
fn work(conn: &Connection) {
  loop {
    let next = {
      let mut queue = conn.queue.lock().unwrap();
      loop {
        if let Some(work) = queue.work.pop_front() {
          break work;
        }
        if queue.closed {
          return;
        }
        queue = conn.wake.wait(queue).unwrap();
      }
    };

    let (reply, job) = match next {
      Work::Task { job, task, start, count } => {
        let reply = render_task(conn, job, task, start, count);
        LOAD.fetch_sub(1, Ordering::Relaxed);
        reply
      }
      Work::Probe { size } => probe(conn, size as usize),
    };
    if job.is_some() {
      REMOVING.fetch_add(1, Ordering::SeqCst); // before the answer goes, so finish can't miss it
    }
    let sent = send(conn, &reply);
    if let Some(job) = job {
      let (hub, server) = (conn.hub.clone(), conn.server.clone());
      thread::spawn(move || {
        hub.remove(&server, &job);
        REMOVING.fetch_sub(1, Ordering::SeqCst);
      });
    }
    if sent.is_err() {
      return;
    }
  }
}

// a task as a job on the render server, its job file for job/spec.rs. back comes the answer for the
// farm, and the job's name if there's one to remove
fn render_task(conn: &Connection, job: u32, task: u32, start: u32, count: u32) -> (Msg, Option<String>) {
  let found = conn.jobs.lock().unwrap().iter().find(|(id, _)| *id == job).map(|(_, j)| j.clone());
  let Some(j) = found else {
    return (Msg::Error { text: format!("task {task}: no job {job}") }, None);
  };
  if count == 0 || start as u64 + count as u64 > j.width as u64 * j.height as u64 {
    return (Msg::Error { text: format!("task {task}: pixels {start}..{} are past the image", start as u64 + count as u64) }, None);
  }

  let data = task_file(&j, start, count);
  let name = format!("{}-{job}-{task}", conn.session);
  let reply = match conn.hub.render(&conn.server, &name, &data, &|| stopped(conn)) {
    Ok((bytes, secs)) => Msg::Packed { job, task, secs, load: LOAD.load(Ordering::Relaxed), bytes }, // packed on the render server
    Err(e) => Msg::Error { text: format!("task {task}: {e}") },
  };
  (reply, Some(name))
}

// the job file of one task: where the scene is, the job, and which part of the shuffled pixel order
fn task_file(j: &RelayJob, start: u32, count: u32) -> String {
  let mut file = serde_json::json!({
    "scene_file": j.scene_file, "camera": j.camera, "width": j.width, "height": j.height, "n": j.n,
    "seed": j.seed, "start": start, "count": count, "format": "packed", // sorted and deflated on the render server (pack.rs)
  });
  // patch files only when there are any
  if !j.patch_files.is_empty() {
    file["patch_files"] = serde_json::json!(j.patch_files);
  }
  file.to_string()
}

// the sample task: the benchmark scene, built into the ray tracer on the render server
fn probe(conn: &Connection, size: usize) -> (Msg, Option<String>) {
  let size = size.min(scenes::PROBES.len() - 1); // past the large one is the large one, as in scenes::probe
  let bench = scenes::probe(size);
  let samples = bench.width * bench.height * bench.n * bench.n;
  let name = format!("{}-probe-{}", conn.session, next());
  let data = serde_json::json!({ "probe": true, "size": size }).to_string();
  let reply = match conn.hub.render(&conn.server, &name, &data, &|| stopped(conn)) {
    Ok((_, secs)) => Msg::Probed { secs, samples, threads: conn.threads, load: LOAD.load(Ordering::Relaxed), os_load: -1.0 },
    Err(e) => Msg::Error { text: format!("probe: {e}") },
  };
  (reply, Some(name))
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;
  use crate::job::spec::Spec;
  use crate::raytracer::camera::Camera;
  use crate::raytracer::sampler::pixel_order;

  /// The `--hub` address becomes the base URL of the hub's API: `http://` in front, port 8000 when none is
  /// given, and no slash at the end.
  #[test]
  fn hub_address_gets_the_port_and_http() {
    assert_eq!(Hub::new("10.20.0.1").unwrap().base, "http://10.20.0.1:8000");
    assert_eq!(Hub::new("10.20.0.1:9000").unwrap().base, "http://10.20.0.1:9000");
    assert_eq!(Hub::new("http://127.0.0.1:8000/").unwrap().base, "http://127.0.0.1:8000");
  }

  /// The relay's checksum has to be the hub's (FNV-1a 64, from the hub's `file_packets.rs`), or every file a
  /// relay sends would look damaged to the hub.
  #[test]
  fn checksum_is_the_hubs() {
    // FNV-1a 64 of the empty string and of "a", the values the hub's file_packets.rs computes.
    assert_eq!(checksum(b""), "cbf29ce484222325");
    assert_eq!(checksum(b"a"), "af63dc4c8601ec8c");
  }

  /// The job file a relay writes for a task is one `raytracer job` accepts: the same slice of the pixel order,
  /// the same size and sample count, and a camera that decodes to exactly the bytes the farm sent.
  #[test]
  fn task_file_is_a_job_file_the_ray_tracer_takes() {
    let bench = scenes::benchmark();
    let mut w = Writer::new();
    bench.camera.encode(&mut w);
    let j = RelayJob { scene_file: "scene-00000000000000ff.bin".into(), patch_files: Vec::new(), camera: hex(&w.bytes), width: 64, height: 48, n: 2, seed: 77 };
    let spec = Spec::parse(&task_file(&j, 10, 20)).unwrap();
    assert_eq!(spec.pixels(), pixel_order(64 * 48, 77)[10..30]);
    assert_eq!((spec.width(), spec.height(), spec.n()), (64, 48, 2));

    // The camera comes back out bit for bit.
    let bytes = crate::job::spec::unhex(spec.camera.as_deref().unwrap()).unwrap();
    let mut again = Writer::new();
    Camera::decode(&mut crate::network::wire::Reader::new(&bytes)).unwrap().encode(&mut again);
    assert_eq!(again.bytes, w.bytes);
  }

  /// When nothing answers at the hub's address, `relays` fails with a message saying the hub can't be reached,
  /// which is what the command line shows before it offers to render here.
  #[test]
  fn an_unreachable_hub_says_so() {
    let gone = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string(); // Nothing listens there once the listener is dropped.
    let e = relays(&gone).unwrap_err();
    assert!(e.contains("can't reach the hub"), "{e}");
  }

  /// A relay's job file lists `patch_files` only when the scene has patches to apply and leaves the field out
  /// otherwise. The test also checks how `size` prints byte counts in the relay's messages.
  #[test]
  fn task_file_names_patch_files_only_when_there_are_some() {
    let mut w = Writer::new();
    scenes::benchmark().camera.encode(&mut w);
    let job = |patch_files: Vec<String>| RelayJob {
      scene_file: "scene-00000000000000ff.bin".into(), patch_files, camera: hex(&w.bytes), width: 64, height: 48, n: 2, seed: 77,
    };
    let spec = Spec::parse(&task_file(&job(vec!["patch-0000000000000100.bin".into()]), 0, 10)).unwrap();
    assert_eq!(spec.patch_files, Some(vec!["patch-0000000000000100.bin".to_string()]));
    assert!(!task_file(&job(Vec::new()), 0, 10).contains("patch_files"));
    assert_eq!(size(412), "412 bytes");
    assert_eq!(size(1_650_000), "1.6 MB");
  }
}
