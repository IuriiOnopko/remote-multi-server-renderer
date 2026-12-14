use std::collections::{HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, BufReader, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::network::delta::Bases;
use crate::network::pack;
use crate::network::protocol::{KEEP, MAX_N, MAX_PIXELS, Msg, VERSION, invalid, read_msg, with_port};
use crate::network::server;
use crate::raytracer::camera::Camera;
use crate::raytracer::sampler::pixel_order;
use crate::scenes;

// the user's machine in the proposal: it sends every server the scene once, then pixel arrays sized
// to how fast that server turned out to be, and collects the resolved pixels. one thread makes all
// the decisions (Plan::run); every server also has a reader thread and a writer thread, so a slow
// connection never holds the others up

const TASK_SECS: f32 = 0.5;       // once its speed is known, a task should keep a server busy about this long
const PING_TIMES: f32 = 10.0;     // and at least this many times its ping (a relay's ping is every call through the hub)
const WINDOW: usize = 3;          // tasks a server holds: the one it renders + the following ones in its queue
const SAMPLE_PIXELS: f32 = 256.0; // a server's first task of a job (the sample task)
const MIN_TASK: f32 = 32.0;
const MAX_TASK: f32 = 65536.0;
const SLOW: f32 = 2.0;            // two tasks in a row this many times slower than expected -> take back that server's queue
const MEASURE_SECS: f32 = 0.05;   // a task quicker than this says too little about a server's speed
const PROBE_SECS: f32 = 1.0;      // a bigger probe only goes out if it would take less than this
const TASK_TIMEOUT: f32 = 60.0;   // seconds before a task (and its server) is given up on
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const TICK: Duration = Duration::from_millis(250); // how often timeouts are checked

pub enum Event {
  Servers(Vec<ServerInfo>),                         // after anything about a server changed
  Pixels { job: u32, idx: Vec<u32>, rgb: Vec<u8> }, // resolved pixels: index x + y * width, 3 bytes each
  Done { job: u32, secs: f32 },
  Failed { job: u32, reason: String },
  Delta { job: u32, scene: usize, patch: usize, moves: usize }, // a server that has the base gets `patch` bytes, not `scene`
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
  Connecting,
  Ready,
  Down(String),
}

// answer to a sample task on the benchmark scene ("compute time / server load")
#[derive(Clone, Copy, Debug)]
pub struct Probe {
  pub secs: f32,            // compute time
  pub samples_per_sec: f32, // rays per second
  pub ping_ms: f32,         // round trip minus compute time
  pub load: u32,            // tasks queued on the server, from every client
  pub os_load: f32,         // 1 minute load average, -1 if the server can't tell
}

#[derive(Clone, Debug)]
pub struct ServerInfo {
  pub name: String,
  pub state: State,
  pub threads: u32,
  pub probe: Option<Probe>,
  pub probing: bool, // its probes are still going, small to large
  pub speed: f32,  // pixels per second on the current (or last) job
  pub pixels: u64, // pixels it resolved for that job
  pub tasks: u32,  // tasks it finished for that job
  pub queued: u32, // tasks sent and not back yet
  pub dropped: u32, // tasks taken back out of its queue
}

enum Input {
  Render { id: u32, scene: Arc<Vec<u8>>, camera: Camera, width: u32, height: u32, n: u32 },
  Probe,
  Cancel,
  Quit,
  Up { link: usize, attempt: u32, threads: u32, out: Sender<Arc<Vec<u8>>> },
  Msg { link: usize, attempt: u32, msg: Msg },
  Lost { link: usize, attempt: u32, reason: String },
}

// the handle the cli and the viewer hold
pub struct Farm {
  input: Sender<Input>,
  pub events: Receiver<Event>,
  next_job: u32,
}

impl Farm {
  // connects to every address (no port -> 7878). local_threads also starts a server on this machine,
  // so it renders its share too
  pub fn start(addrs: &[String], local_threads: Option<usize>) -> io::Result<Farm> {
    let (input, inputs) = mpsc::channel();
    let (event_out, events) = mpsc::channel();

    let mut links = Vec::new();
    if let Some(threads) = local_threads {
      let addr = server::spawn("127.0.0.1:0", threads)?;
      links.push(Link::new("local".to_string(), addr.to_string()));
    }
    for addr in addrs {
      // "render-1=127.0.0.1:50123" gives a server its name (a relay to the hub's render-1, hub.rs)
      let (name, addr) = addr.split_once('=').unwrap_or((addr, addr));
      links.push(Link::new(name.to_string(), with_port(addr))); // a plain address is its own name
    }
    for (i, link) in links.iter().enumerate() {
      dial(i, link.attempt, link.addr.clone(), input.clone());
    }

    let plan = Plan { links, job: None, input: input.clone(), events: event_out, bases: Bases::new() };
    thread::spawn(move || plan.run(inputs));
    Ok(Farm { input, events, next_job: 1 })
  }

  // starts a render (stopping the one before, if any). scene is Scene::encode()
  pub fn render(&mut self, scene: Arc<Vec<u8>>, camera: Camera, width: u32, height: u32, n: u32) -> u32 {
    let id = self.next_job;
    self.next_job += 1;
    self.input.send(Input::Render { id, scene, camera, width, height, n }).ok();
    id
  }

  // a sample task for every server, and another try at the ones that were down
  pub fn probe(&self) {
    self.input.send(Input::Probe).ok();
  }

  pub fn cancel(&self) {
    self.input.send(Input::Cancel).ok();
  }
}

impl Drop for Farm {
  fn drop(&mut self) {
    self.input.send(Input::Quit).ok();
  }
}

#[derive(Clone, Copy)]
struct Task {
  id: u32,
  start: u32,
  count: u32,
  sent: Instant,
}

// one render server, as the plan sees it
struct Link {
  name: String,
  addr: String,
  attempt: u32, // which connection try this is; anything from an older one is ignored
  state: State,
  out: Option<Sender<Arc<Vec<u8>>>>, // frames for its writer thread
  threads: u32,
  scenes: VecDeque<u64>, // scenes it still has, oldest first
  jobs: HashSet<u32>,
  tasks: VecDeque<Task>, // sent and not back yet, oldest first: the front one is the one rendering
  speed: f32,            // pixels per second (compute time) on this job, 0 = sample task not back yet
  probe: Option<Probe>,
  probe_sent: Option<Instant>,
  probe_size: usize,  // the size of the probe out (scenes::PROBES)
  probed: usize,      // the biggest size it has answered, the one its speed comes from
  probe_wanted: bool, // probe as soon as it's connected
  dropping: bool,     // a Drop is out, waiting for Dropped
  slow: u32,          // slow results in a row (one alone can just be a busy moment on that machine)
  pixels: u64,
  done: u32,
  dropped: u32,
}

impl Link {
  fn new(name: String, addr: String) -> Self {
    Link {
      name,
      addr,
      attempt: 0,
      state: State::Connecting,
      out: None,
      threads: 0,
      scenes: VecDeque::new(),
      jobs: HashSet::new(),
      tasks: VecDeque::new(),
      speed: 0.0,
      probe: None,
      probe_sent: None,
      probe_size: 0,
      probed: 0,
      probe_wanted: false,
      dropping: false,
      slow: 0,
      pixels: 0,
      done: 0,
      dropped: 0,
    }
  }

  // true if the server doesn't have this scene; it's counted as sent from now on. forgets the oldest
  // past KEEP exactly like the server does
  fn needs_scene(&mut self, id: u64) -> bool {
    if self.scenes.contains(&id) {
      return false;
    }
    self.scenes.push_back(id);
    if self.scenes.len() > KEEP {
      self.scenes.pop_front();
    }
    true
  }

  fn queued_pixels(&self) -> u64 {
    self.tasks.iter().map(|t| t.count as u64).sum()
  }

  // seconds until everything it holds is done, at its current speed
  fn finish_secs(&self) -> f32 {
    self.queued_pixels() as f32 / self.speed
  }
}

// the job being rendered
struct Running {
  id: u32,
  scene_id: u64,
  scene_frame: Arc<Vec<u8>>, // encoded once, the same bytes go to every server
  job_frame: Arc<Vec<u8>>,
  order: Vec<u32>,           // every pixel once, shuffled (random pixel selection)
  next: u32,                 // order[next..] hasn't been handed out yet
  returned: Vec<(u32, u32)>, // (start, count) taken back from dropped tasks and lost servers
  left: u64,                 // pixels not back yet
  next_task: u32,
  started: Instant,
  patch: Option<(u64, Arc<Vec<u8>>)>, // base scene id and the Patch frame, for servers that have that base
}

impl Running {
  fn unassigned(&self) -> u64 {
    let returned: u64 = self.returned.iter().map(|&(_, count)| count as u64).sum();
    (self.order.len() as u64 - self.next as u64) + returned
  }

  // up to `size` pixels nobody has: taken-back ones first, then fresh ones from the order
  fn take(&mut self, size: u32) -> Option<(u32, u32)> {
    if let Some((start, count)) = self.returned.pop() {
      if count > size {
        self.returned.push((start + size, count - size));
        return Some((start, size));
      }
      return Some((start, count));
    }
    let total = self.order.len() as u32;
    if self.next >= total {
      return None;
    }
    let count = size.min(total - self.next);
    let start = self.next;
    self.next += count;
    Some((start, count))
  }
}

struct Plan {
  links: Vec<Link>,
  job: Option<Running>,
  input: Sender<Input>, // for dialing a server again
  events: Sender<Event>,
  bases: Bases, // scenes sent whole, to make patches against (delta.rs)
}

impl Plan {
  fn run(mut self, inputs: Receiver<Input>) {
    loop {
      match inputs.recv_timeout(TICK) {
        Ok(Input::Quit) | Err(RecvTimeoutError::Disconnected) => return,
        Ok(input) => self.handle(input),
        Err(RecvTimeoutError::Timeout) => {}
      }
      self.check_timeouts();
    }
  }

  fn handle(&mut self, input: Input) {
    match input {
      Input::Render { id, scene, camera, width, height, n } => self.start(id, scene, camera, width, height, n),
      Input::Probe => self.probe_all(),
      Input::Cancel => self.cancel(),
      Input::Quit => {}
      Input::Up { link, attempt, threads, out } => {
        if self.links[link].attempt != attempt {
          return;
        }
        let l = &mut self.links[link];
        l.state = State::Ready;
        l.out = Some(out);
        l.threads = threads;
        l.scenes.clear();
        l.jobs.clear();
        if l.probe_wanted {
          l.probe_wanted = false;
          send_probe(l, 0);
        }
        self.fill();
        self.emit_servers();
      }
      Input::Msg { link, attempt, msg } => {
        if self.links[link].attempt == attempt {
          self.on_msg(link, msg);
        }
      }
      Input::Lost { link, attempt, reason } => {
        if self.links[link].attempt == attempt {
          self.lose(link, reason);
        }
      }
    }
  }

  fn emit(&self, event: Event) {
    self.events.send(event).ok();
  }

  fn emit_servers(&self) {
    let infos = self
      .links
      .iter()
      .map(|l| ServerInfo {
        name: l.name.clone(),
        state: l.state.clone(),
        threads: l.threads,
        probe: l.probe,
        probing: l.probe_sent.is_some() || l.probe_wanted,
        speed: l.speed,
        pixels: l.pixels,
        tasks: l.done,
        queued: l.tasks.len() as u32,
        dropped: l.dropped,
      })
      .collect();
    self.emit(Event::Servers(infos));
  }

  fn start(&mut self, id: u32, scene: Arc<Vec<u8>>, camera: Camera, width: u32, height: u32, n: u32) {
    self.cancel(); // one job at a time
    if width == 0 || height == 0 || width as u64 * height as u64 > MAX_PIXELS as u64 || n == 0 || n > MAX_N {
      self.emit(Event::Failed { job: id, reason: format!("{width} x {height} with {n} x {n} samples is more than a server takes") });
      return;
    }

    // a patch against a scene sent whole before, when that's much smaller (delta.rs). every server
    // renders what the patch makes, so they all have the same scene, patched or whole
    let delta = self.bases.diff(&scene);
    let (scene, delta) = match delta {
      Some((base, d)) => (Arc::new(d.scene), Some((base, d.patch, d.moves))),
      None => (scene, None),
    };
    let mut hasher = DefaultHasher::new();
    scene.hash(&mut hasher);
    let scene_id = hasher.finish(); // same scene bytes -> same id, so a server that has it isn't sent it again
    let seed = 0x5EED_0000 + id as u64;
    let order = pixel_order(width * height, seed);
    let scene_frame = Arc::new(Msg::Scene { id: scene_id, bytes: scene.to_vec() }.encode());
    let job_frame = Arc::new(Msg::Job { id, scene: scene_id, camera, width, height, n, seed }.encode());
    // the patch goes in the store too, for the hub relays; a whole scene is a base from now on
    let patch = match delta {
      Some((base, patch, moves)) => {
        self.bases.add_patch(scene_id, &patch);
        self.emit(Event::Delta { job: id, scene: scene.len(), patch: patch.len(), moves });
        Some((base, Arc::new(Msg::Patch { id: scene_id, base, bytes: patch }.encode())))
      }
      None => {
        self.bases.add(scene_id, scene.clone());
        None
      }
    };

    // every server starts the job with a sample task, so its speed is measured on this scene
    for link in &mut self.links {
      link.jobs.clear(); // the old jobs' tasks are never sent again
      link.speed = 0.0;
      link.pixels = 0;
      link.done = 0;
      link.dropped = 0;
    }
    self.job = Some(Running {
      id,
      scene_id,
      scene_frame,
      job_frame,
      left: order.len() as u64,
      order,
      next: 0,
      returned: Vec::new(),
      next_task: 1,
      started: Instant::now(),
      patch,
    });
    self.fill();
    self.check_alive();
    self.emit_servers();
  }

  // hands out pixels until every ready server holds its window of tasks
  fn fill(&mut self) {
    let Plan { links, job, .. } = self;
    let Some(job) = job.as_mut() else { return };

    let mut ready: Vec<usize> = (0..links.len()).filter(|&i| links[i].state == State::Ready).collect();
    ready.sort_by(|&a, &b| links[b].speed.total_cmp(&links[a].speed)); // fastest picks first
    let total_speed: f32 = ready.iter().map(|&i| links[i].speed).sum();
    let best_probe = links.iter().filter_map(|l| l.probe).map(|p| p.samples_per_sec).fold(0.0, f32::max);

    for &i in &ready {
      let link = &mut links[i];
      if link.dropping {
        continue; // nothing new until it says which of its tasks it gave back
      }
      let window = if link.speed > 0.0 { WINDOW } else { 1 }; // only the sample task until it's back
      while link.tasks.len() < window {
        let size = task_size(link, job.unassigned(), total_speed, best_probe);
        let Some((start, count)) = job.take(size) else { break };
        send_task(link, job, start, count);
      }
    }
    if job.unassigned() == 0 {
      steal(links, job.id);
    }
  }

  fn on_msg(&mut self, i: usize, msg: Msg) {
    match msg {
      Msg::Done { job, task, secs, rgb, .. } => self.on_done(i, job, task, secs, rgb),
      Msg::Packed { job, task, secs, bytes, .. } => self.on_packed(i, job, task, secs, bytes),
      Msg::Dropped { job, tasks } => self.on_dropped(i, job, tasks),
      Msg::Probed { secs, samples, load, os_load, .. } => {
        let link = &mut self.links[i];
        let round_trip = link.probe_sent.take().map_or(secs, |t| t.elapsed().as_secs_f32());
        let mut probe = Probe {
          secs,
          samples_per_sec: samples as f32 / secs.max(1e-6),
          ping_ms: (round_trip - secs).max(0.0) * 1000.0,
          load,
          os_load,
        };
        // the speed stays the biggest probe's, where starting the threads counts least, so the small one
        // every round starts with doesn't pull it down. the ping is the round's smallest, it sends back least
        if let Some(last) = link.probe {
          if link.probe_size < link.probed {
            (probe.secs, probe.samples_per_sec) = (last.secs, last.samples_per_sec);
          }
          if link.probe_size > 0 {
            probe.ping_ms = probe.ping_ms.min(last.ping_ms);
          }
        }
        link.probed = link.probed.max(link.probe_size);
        link.probe = Some(probe);
        // then the next size up, unless there's real work for it or that would take too long 
        // TODO: pi might fail the largest probe, should test later
        let next = link.probe_size + 1;
        if next < scenes::PROBES.len() && self.job.is_none() && link.tasks.is_empty() {
          let (width, height, n) = scenes::PROBES[next];
          if (width * height * n * n) as f32 / probe.samples_per_sec < PROBE_SECS {
            send_probe(link, next);
          }
        }
        self.emit_servers();
      }
      Msg::Error { text } => self.lose(i, format!("server said: {text}")),
      _ => self.lose(i, "sent a message only a client sends".to_string()),
    }
  }

  // a task's pixels as pack.rs packed them, unpacked with the task's own pixel indices.
  // ones that don't unpack lose the server, and its tasks go to the others
  fn on_packed(&mut self, i: usize, job_id: u32, task_id: u32, secs: f32, bytes: Vec<u8>) {
    let Some(job) = self.job.as_ref().filter(|j| j.id == job_id) else { return }; // a cancelled job's leftovers
    let Some(task) = self.links[i].tasks.iter().find(|t| t.id == task_id) else { return };
    match pack::unpack(&job.order[task.start as usize..(task.start + task.count) as usize], &bytes) {
      Ok(rgb) => self.on_done(i, job_id, task_id, secs, rgb),
      Err(e) => self.lose(i, format!("sent task {task_id} broken: {e}")),
    }
  }

  // resolved pixels + compute time
  fn on_done(&mut self, i: usize, job_id: u32, task_id: u32, secs: f32, rgb: Vec<u8>) {
    let Some(job) = self.job.as_mut().filter(|j| j.id == job_id) else { return }; // a cancelled job's leftovers
    let link = &mut self.links[i];
    let Some(k) = link.tasks.iter().position(|t| t.id == task_id) else { return };
    let task = link.tasks.remove(k).unwrap();
    if rgb.len() != task.count as usize * 3 {
      job.returned.push((task.start, task.count));
      self.lose(i, format!("sent {} bytes for {} pixels", rgb.len(), task.count));
      return;
    }

    // pixels per second of compute time (measured on the server, so the network isn't in it). the last
    // tiny tasks of a job are mostly thread start-up, so they don't count unless nothing else has
    let measured = task.count as f32 / secs.max(1e-6);
    let expected = link.speed;
    let telling = secs >= MEASURE_SECS;
    if expected == 0.0 {
      link.speed = measured;
    } else if telling {
      link.speed = 0.5 * (expected + measured);
    }
    link.pixels += task.count as u64;
    link.done += 1;
    job.left -= task.count as u64;
    let idx = job.order[task.start as usize..(task.start + task.count) as usize].to_vec();

    // "high time per pixel": far slower than this server has been, twice in a row -> its queued tasks go
    // back to be shared out
    if telling && expected > 0.0 {
      link.slow = if measured * SLOW < expected { link.slow + 1 } else { 0 };
    }
    if link.slow >= 2 && link.tasks.len() > 1 {
      link.slow = 0;
      let queued = link.tasks.iter().skip(1).map(|t| t.id).collect();
      request_drop(link, job_id, queued);
    }

    let finished = job.left == 0;
    let total_secs = job.started.elapsed().as_secs_f32();
    self.emit(Event::Pixels { job: job_id, idx, rgb });
    if finished {
      self.job = None;
      self.emit(Event::Done { job: job_id, secs: total_secs });
    } else {
      self.fill();
    }
    self.emit_servers();
  }

  fn on_dropped(&mut self, i: usize, job_id: u32, ids: Vec<u32>) {
    let link = &mut self.links[i];
    if let Some(job) = self.job.as_mut().filter(|j| j.id == job_id) {
      for id in ids {
        if let Some(k) = link.tasks.iter().position(|t| t.id == id) {
          let task = link.tasks.remove(k).unwrap();
          job.returned.push((task.start, task.count));
          link.dropped += 1;
        }
      }
    }
    // still dropping while the others share out what it gave back, so it can't take it straight back
    // and be asked for it again, over and over
    self.fill();
    self.links[i].dropping = false;
    self.emit_servers();
  }

  // a server is gone: whatever it held goes back to be shared out
  fn lose(&mut self, i: usize, reason: String) {
    let link = &mut self.links[i];
    if let State::Down(_) = link.state {
      return;
    }
    link.state = State::Down(reason);
    link.attempt += 1;   // ignore anything that connection still sends
    link.out = None; // its writer thread stops and closes the socket
    link.scenes.clear();
    link.jobs.clear();
    link.dropping = false;
    link.probe_sent = None;
    link.speed = 0.0;
    let tasks: Vec<Task> = link.tasks.drain(..).collect();
    if let Some(job) = self.job.as_mut() {
      job.returned.extend(tasks.iter().map(|t| (t.start, t.count)));
    }
    self.fill();
    self.check_alive();
    self.emit_servers();
  }

  fn redial(&mut self, i: usize) {
    let link = &mut self.links[i];
    link.attempt += 1;
    link.state = State::Connecting;
    dial(i, link.attempt, link.addr.clone(), self.input.clone());
  }

  fn probe_all(&mut self) {
    for i in 0..self.links.len() {
      let state = self.links[i].state.clone();
      match state {
        State::Ready if self.links[i].probe_sent.is_some() => {} // its round is still going
        State::Ready => send_probe(&mut self.links[i], 0),
        State::Connecting => self.links[i].probe_wanted = true,
        State::Down(_) => {
          self.links[i].probe_wanted = true;
          self.redial(i);
        }
      }
    }
    self.emit_servers();
  }

  fn cancel(&mut self) {
    let Some(job) = self.job.take() else { return };
    for link in &mut self.links {
      // what's queued can go; whatever still comes back for this job is ignored
      let queued = link.tasks.iter().skip(1).map(|t| t.id).collect();
      request_drop(link, job.id, queued);
      link.tasks.clear();
    }
    self.emit(Event::Failed { job: job.id, reason: "cancelled".to_string() });
    self.emit_servers();
  }

  // a task that takes far too long means a hung server: give up on it
  fn check_timeouts(&mut self) {
    for i in 0..self.links.len() {
      let link = &self.links[i];
      let Some(front) = link.tasks.front() else { continue };
      let expected = if link.speed > 0.0 { front.count as f32 / link.speed } else { 0.0 };
      if front.sent.elapsed().as_secs_f32() > TASK_TIMEOUT.max(20.0 * expected) {
        self.lose(i, "a task timed out".to_string());
      }
    }
  }

  // fail the job if there's no server left to finish it
  fn check_alive(&mut self) {
    let Some(job) = &self.job else { return };
    if self.links.iter().all(|l| matches!(l.state, State::Down(_))) {
      let id = job.id;
      self.job = None;
      self.emit(Event::Failed { job: id, reason: "no render server is reachable".to_string() });
    }
  }
}

fn task_size(link: &Link, unassigned: u64, total_speed: f32, best_probe: f32) -> u32 {
  if link.speed == 0.0 {
    // the sample task, smaller for a server that was slower at its last probe
    let share = match link.probe {
      Some(p) if best_probe > 0.0 => p.samples_per_sec / best_probe,
      _ => 1.0,
    };
    return (SAMPLE_PIXELS * share).max(MIN_TASK).round() as u32;
  }
  // about TASK_SECS of work, but near the end no more than this server's share of what's left, so
  // the servers finish together instead of everyone waiting on one big last task
  // longer for a server whose every task costs a while on top (its probe's ping): through the
  // hub a task is several calls, so its tasks take PING_TIMES that and the calls stay a tenth of the time
  let secs = link.probe.map_or(TASK_SECS, |p| TASK_SECS.max(PING_TIMES * p.ping_ms / 1000.0));
  let share = unassigned as f32 * link.speed / total_speed.max(link.speed);
  (link.speed * secs).min(share).clamp(MIN_TASK, MAX_TASK * secs / TASK_SECS).round() as u32
}

fn send_task(link: &mut Link, job: &mut Running, start: u32, count: u32) {
  if link.out.is_none() {
    job.returned.push((start, count)); // can't happen for a ready server, but never lose pixels
    return;
  }
  // a server that has the patch's base gets the patch instead of the scene. the base moves to the
  // back of its scenes first, as on the server (server.rs), so it stays while patches of it go out
  let patch = job.patch.as_ref().filter(|(base, _)| !link.scenes.contains(&job.scene_id) && link.scenes.contains(base));
  if let Some((base, _)) = patch {
    link.scenes.retain(|s| s != base);
    link.scenes.push_back(*base);
  }
  // scene and job once per server, then the 21 byte task
  let (new_scene, new_job) = (link.needs_scene(job.scene_id), link.jobs.insert(job.id));
  let out = link.out.as_ref().unwrap();
  if new_scene {
    out.send(patch.map_or(&job.scene_frame, |(_, frame)| frame).clone()).ok(); // the patch, or the whole scene
  }
  if new_job {
    out.send(job.job_frame.clone()).ok();
  }
  let task = job.next_task;
  job.next_task += 1;
  out.send(Arc::new(Msg::Task { job: job.id, task, start, count }.encode())).ok();
  link.tasks.push_back(Task { id: task, start, count, sent: Instant::now() });
}

// "drop following pixel array from queue"
fn request_drop(link: &mut Link, job: u32, tasks: Vec<u32>) {
  if tasks.is_empty() || link.dropping {
    return;
  }
  if let Some(out) = &link.out {
    out.send(Arc::new(Msg::Drop { job, tasks }.encode())).ok();
    link.dropping = true;
  }
}

// the first probe of a round is the small one (size 0), each answer sends the next (on_msg)
fn send_probe(link: &mut Link, size: usize) {
  if let Some(out) = &link.out {
    out.send(Arc::new(Msg::Probe { size: size as u32 }.encode())).ok();
    link.probe_sent = Some(Instant::now());
    link.probe_size = size;
  }
}

// nothing left to hand out: a server with room takes the last queued task of the server that would
// finish last, if it would get it done clearly sooner
fn steal(links: &mut [Link], job: u32) {
  for i in 0..links.len() {
    let thief = &links[i];
    if thief.state != State::Ready || thief.speed == 0.0 || thief.tasks.len() >= WINDOW {
      continue;
    }
    let (speed, held) = (thief.speed, thief.queued_pixels());
    let victim = (0..links.len())
      .filter(|&j| {
        let v = &links[j];
        j != i && v.state == State::Ready && !v.dropping && v.tasks.len() >= 2 && v.speed > 0.0
      })
      .max_by(|&a, &b| links[a].finish_secs().total_cmp(&links[b].finish_secs()));
    let Some(j) = victim else { continue };

    let last = *links[j].tasks.back().unwrap();
    let mine = (held + last.count as u64) as f32 / speed;
    if mine < 0.75 * links[j].finish_secs() {
      request_drop(&mut links[j], job, vec![last.id]);
    }
  }
}

// connects on its own thread, then stays on as that server's reader
fn dial(link: usize, attempt: u32, addr: String, input: Sender<Input>) {
  thread::spawn(move || {
    let reason = match connect(&addr) {
      Err(e) => format!("can't connect: {e}"),
      Ok((stream, threads)) => {
        let (out, frames) = mpsc::channel();
        match stream.try_clone() {
          Ok(writer) => {
            thread::spawn(move || write_frames(writer, frames));
          }
          Err(e) => {
            input.send(Input::Lost { link, attempt, reason: e.to_string() }).ok();
            return;
          }
        }
        if input.send(Input::Up { link, attempt, threads, out }).is_err() {
          return;
        }
        let mut reader = BufReader::new(stream);
        loop {
          match read_msg(&mut reader) {
            Ok(msg) => {
              if input.send(Input::Msg { link, attempt, msg }).is_err() {
                return;
              }
            }
            Err(e) => break format!("connection lost: {e}"),
          }
        }
      }
    };
    input.send(Input::Lost { link, attempt, reason }).ok();
  });
}

fn connect(addr: &str) -> io::Result<(TcpStream, u32)> {
  let target = addr.to_socket_addrs()?.next().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such host"))?;
  let mut stream = TcpStream::connect_timeout(&target, CONNECT_TIMEOUT)?;
  stream.set_nodelay(true)?;
  stream.set_read_timeout(Some(CONNECT_TIMEOUT))?; // only while waiting for Welcome
  stream.write_all(&Msg::Hello { version: VERSION }.encode())?;
  let threads = match read_msg(&mut stream)? {
    Msg::Welcome { version, threads } if version == VERSION => threads,
    Msg::Welcome { version, .. } => return Err(invalid(format!("server is version {version}, this client is {VERSION}"))),
    Msg::Error { text } => return Err(invalid(text)), // a relay says why its server can't be used
    _ => return Err(invalid("server didn't answer with Welcome")),
  };
  stream.set_read_timeout(None)?;
  Ok((stream, threads))
}

fn write_frames(mut stream: TcpStream, frames: Receiver<Arc<Vec<u8>>>) {
  for frame in frames {
    if stream.write_all(&frame).is_err() {
      break;
    }
  }
  // the plan let go of this server (or the socket broke): close it so the reader stops too
  stream.shutdown(Shutdown::Both).ok();
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;
  use std::net::TcpListener;
  use crate::network::protocol::write_msg;
  use crate::raytracer::trace::render_pixels;
  use crate::scenes;

  /// Waits for a job to end and returns the whole image, each pixel at its index, or the reason the job failed.
  /// Panics if a pixel arrives twice or if Done comes with pixels missing.
  fn collect(farm: &Farm, job: u32, pixels: u32) -> Result<Vec<u8>, String> {
    let mut image = vec![0u8; pixels as usize * 3];
    let mut seen = vec![false; pixels as usize];
    loop {
      match farm.events.recv_timeout(Duration::from_secs(30)).expect("farm went quiet") {
        Event::Pixels { job: j, idx, rgb } if j == job => {
          for (k, &i) in idx.iter().enumerate() {
            assert!(!seen[i as usize], "pixel {i} came back twice");
            seen[i as usize] = true;
            image[3 * i as usize..3 * i as usize + 3].copy_from_slice(&rgb[3 * k..3 * k + 3]);
          }
        }
        Event::Done { job: j, .. } if j == job => {
          assert!(seen.iter().all(|&s| s), "done with pixels missing");
          return Ok(image);
        }
        Event::Failed { job: j, reason } if j == job => return Err(reason),
        _ => {}
      }
    }
  }

  /// The benchmark scene at 96 x 72, with the image this machine renders for it in plain index order, to
  /// compare farm renders against.
  fn reference() -> (crate::raytracer::trace::Job, Vec<u8>) {
    let mut job = scenes::benchmark();
    job.width = 96;
    job.height = 72;
    let all: Vec<u32> = (0..job.width * job.height).collect();
    let image = render_pixels(&job.scene, &job.camera, job.width, job.height, job.n, &all, 2);
    (job, image)
  }

  /// Renders a job on the farm and waits for the whole image.
  fn render_on(farm: &mut Farm, job: &crate::raytracer::trace::Job) -> Result<Vec<u8>, String> {
    let id = farm.render(Arc::new(job.scene.encode()), job.camera.clone(), job.width, job.height, job.n);
    collect(farm, id, job.width * job.height)
  }

  /// Two local servers with different thread counts, plus this machine, render exactly the image one machine
  /// renders alone, and do so again for a second job, when the servers already have the scene.
  #[test]
  fn farm_renders_the_same_image_as_one_machine() {
    let (job, expected) = reference();
    let a = server::spawn("127.0.0.1:0", 2).unwrap().to_string();
    let b = server::spawn("127.0.0.1:0", 1).unwrap().to_string();
    let mut farm = Farm::start(&[a, b], Some(1)).unwrap();
    assert!(render_on(&mut farm, &job).unwrap() == expected);
    // And again, with the scene already on the servers.
    assert!(render_on(&mut farm, &job).unwrap() == expected);
  }

  /// A server that takes the scene and the job but hangs up on its first task loses that task to the other
  /// server, and the image still comes out complete and identical to one machine's.
  #[test]
  fn pixels_of_a_server_that_dies_are_rendered_by_the_others() {
    // A fake server: it says Welcome, takes the scene and the job, then hangs up at its first task.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let fake = listener.local_addr().unwrap().to_string();
    thread::spawn(move || {
      for stream in listener.incoming() {
        let mut stream = stream.unwrap();
        let _hello = read_msg(&mut stream);
        write_msg(&mut stream, &Msg::Welcome { version: VERSION, threads: 64 }).unwrap();
        while let Ok(msg) = read_msg(&mut stream) {
          if let Msg::Task { .. } = msg {
            break; // Drops the connection.
          }
        }
      }
    });

    let (job, expected) = reference();
    let real = server::spawn("127.0.0.1:0", 2).unwrap().to_string();
    let mut farm = Farm::start(&[fake, real], None).unwrap();
    assert!(render_on(&mut farm, &job).unwrap() == expected);
  }

  /// With its only server unreachable and this machine left out, a render ends in a Failed event instead of
  /// waiting forever.
  #[test]
  fn job_fails_when_no_server_can_be_reached() {
    // A port nothing listens on any more.
    let gone = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
    let mut farm = Farm::start(&[gone], None).unwrap();
    let (job, _) = reference();
    // The connection may fail before or after the job arrives; either way the job must fail.
    assert!(render_on(&mut farm, &job).is_err());
  }

  /// A probe measures every server, this machine's own first under the name "local", and each one ends up Ready
  /// with a speed above zero.
  #[test]
  fn probe_reports_each_servers_speed() {
    let a = server::spawn("127.0.0.1:0", 1).unwrap().to_string();
    let farm = Farm::start(&[a], Some(1)).unwrap();
    farm.probe();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
      assert!(Instant::now() < deadline, "no probe results");
      if let Ok(Event::Servers(infos)) = farm.events.recv_timeout(Duration::from_secs(1)) {
        if infos.iter().all(|s| s.probe.is_some()) {
          assert!(infos.iter().all(|s| s.probe.unwrap().samples_per_sec > 0.0 && s.state == State::Ready));
          assert_eq!(infos[0].name, "local");
          return;
        }
      }
    }
  }

  // ---- The scheduling plan on its own, with channels standing in for the sockets. ----

  /// A `Plan` whose servers are channels instead of sockets, already Ready at the given speeds in pixels per
  /// second (0 for not measured yet). Returns the plan, the frames sent to each server, and the plan's events.
  fn plan_with(speeds: &[f32]) -> (Plan, Vec<Receiver<Arc<Vec<u8>>>>, Receiver<Event>) {
    let (input, _) = mpsc::channel();
    let (events, event_rx) = mpsc::channel();
    let mut links = Vec::new();
    let mut outs = Vec::new();
    for (i, &speed) in speeds.iter().enumerate() {
      let (out, frames) = mpsc::channel();
      let mut link = Link::new(format!("s{i}"), String::new());
      link.state = State::Ready;
      link.out = Some(out);
      link.speed = speed;
      links.push(link);
      outs.push(frames);
    }
    (Plan { links, job: None, input, events, bases: Bases::new() }, outs, event_rx)
  }

  /// Decodes every frame the plan has sent to one server so far, skipping each frame's 4-byte length.
  fn frames(rx: &Receiver<Arc<Vec<u8>>>) -> Vec<Msg> {
    rx.try_iter().map(|f| Msg::decode(&f[4..]).unwrap()).collect()
  }

  /// Any camera works for the plan tests, since nothing gets rendered.
  fn test_camera() -> Camera {
    Camera::new(glam::Vec3::new(0.0, 0.0, 5.0), glam::Vec3::ZERO, glam::Vec3::Y, 45.0, 1.0)
  }

  /// The farm's record of the scenes a server holds forgets them exactly as the server does, keeping the last
  /// `KEEP`, so the farm sends a scene again once the server has dropped it instead of assuming it is still
  /// there.
  #[test]
  fn client_forgets_scenes_the_way_the_server_does() {
    let mut link = Link::new("s".into(), String::new());
    for id in 0..KEEP as u64 {
      assert!(link.needs_scene(id));
    }
    assert!(!link.needs_scene(0)); // Still there.
    assert!(link.needs_scene(99)); // Pushes scene 0 out, as the server would.
    assert!(link.needs_scene(0));  // So it has to be sent again.
  }

  /// A running job hands out pixel ranges given back by dropped tasks or lost servers before new ones, splits a
  /// returned range when a task asks for less, and runs out only when every pixel has been handed out.
  #[test]
  fn running_take_reuses_returned_pixels_first_and_splits_them() {
    let mut job = Running {
      id: 1, scene_id: 0, scene_frame: Arc::new(vec![]), job_frame: Arc::new(vec![]),
      order: (0..100).collect(), next: 0, returned: vec![], left: 100, next_task: 1, started: Instant::now(),
      patch: None,
    };
    assert_eq!(job.take(30), Some((0, 30)));
    job.returned.push((5, 20));
    assert_eq!(job.unassigned(), 70 + 20);
    assert_eq!(job.take(8), Some((5, 8)));   // From the returned range first.
    assert_eq!(job.take(50), Some((13, 12))); // The rest of the returned range.
    assert_eq!(job.take(100), Some((30, 70)));
    assert_eq!(job.take(1), None);
  }

  /// Each server's task is about `TASK_SECS` of work at its measured speed, and near the end of a job no more
  /// than the server's share of the pixels left, so all the servers finish together.
  #[test]
  fn task_size_follows_speed_and_shrinks_near_the_end() {
    let mut fast = Link::new("fast".into(), String::new());
    fast.speed = 10_000.0;
    let mut slow = Link::new("slow".into(), String::new());
    slow.speed = 1_000.0;
    // Plenty left: half a second of work each.
    assert_eq!(task_size(&fast, 1_000_000, 11_000.0, 0.0), 5_000);
    assert_eq!(task_size(&slow, 1_000_000, 11_000.0, 0.0), 500);
    // 1,100 pixels left: each gets its share by speed, 1,000 and 100.
    assert_eq!(task_size(&fast, 1_100, 11_000.0, 0.0), 1_000);
    assert_eq!(task_size(&slow, 1_100, 11_000.0, 0.0), 100);
  }

  /// Before a server has rendered any of the job, its sample task is scaled by its probe speed against the
  /// fastest probe, so a server four times slower gets a quarter of the 256 pixels.
  #[test]
  fn sample_task_is_smaller_for_a_server_that_probed_slower() {
    let mut pi = Link::new("pi".into(), String::new());
    pi.probe = Some(Probe { secs: 1.0, samples_per_sec: 25_000.0, ping_ms: 1.0, load: 0, os_load: -1.0 });
    let mut desktop = Link::new("desktop".into(), String::new());
    desktop.probe = Some(Probe { secs: 0.25, samples_per_sec: 100_000.0, ping_ms: 1.0, load: 0, os_load: -1.0 });
    assert_eq!(task_size(&desktop, 1_000_000, 0.0, 100_000.0), 256);
    assert_eq!(task_size(&pi, 1_000_000, 0.0, 100_000.0), 64);
  }

  /// The sizes of every Probe message sent to one server since the last look.
  fn probes_in(out: &Receiver<Arc<Vec<u8>>>) -> Vec<u32> {
    frames(out).iter().filter_map(|m| if let Msg::Probe { size } = m { Some(*size) } else { None }).collect()
  }

  /// The answer to a probe of the given size that took `secs`.
  fn probed(size: usize, secs: f32) -> Msg {
    let (width, height, n) = scenes::PROBES[size];
    Msg::Probed { secs, samples: width * height * n * n, threads: 8, load: 0, os_load: -1.0 }
  }

  /// A probe round starts with the small probe, and each answer sends the next size up while the server has nothing
  /// else to do: small, medium, then large. A server too slow to answer the next size within `PROBE_SECS` stops
  /// where it is. The next round's small answer brings a new ping but keeps the large probe's speed, and once a job
  /// starts the probe that's out is the round's last.
  #[test]
  fn probes_go_from_small_to_large_until_there_is_work() {
    let (mut plan, outs, _events) = plan_with(&[0.0, 0.0]);
    plan.probe_all();
    for size in 0..scenes::PROBES.len() {
      assert_eq!(probes_in(&outs[0]), vec![size as u32]);
      plan.on_msg(0, probed(size, 0.01));
    }
    assert!(probes_in(&outs[0]).is_empty() && plan.links[0].probe_sent.is_none());
    let large = plan.links[0].probe.unwrap();
    assert_eq!(large.secs, 0.01);

    // 12,288 samples a second would make the medium probe take over a minute.
    assert_eq!(probes_in(&outs[1]), vec![0]);
    plan.on_msg(1, probed(0, 1.0));
    assert!(probes_in(&outs[1]).is_empty() && plan.links[1].probe_sent.is_none());

    // The next round: a slow small answer changes the ping, not the speed, and the medium probe goes out.
    plan.probe_all();
    assert_eq!(probes_in(&outs[0]), vec![0]);
    plan.on_msg(0, probed(0, 0.5));
    let probe = plan.links[0].probe.unwrap();
    assert_eq!((probe.secs, probe.samples_per_sec), (large.secs, large.samples_per_sec));
    assert_eq!(probes_in(&outs[0]), vec![1]);

    // A job starts while the medium probe is out: its answer sends no large one.
    plan.start(1, Arc::new(vec![1, 2, 3]), test_camera(), 100, 100, 2);
    plan.on_msg(0, probed(1, 0.01));
    assert!(probes_in(&outs[0]).is_empty() && plan.links[0].probe_sent.is_none());
  }

  /// The task id and pixel count of every Task message in a list.
  fn tasks_in(msgs: &[Msg]) -> Vec<(u32, u32)> {
    msgs.iter().filter_map(|m| if let Msg::Task { task, count, .. } = m { Some((*task, *count)) } else { None }).collect()
  }

  /// Answers server `i`'s oldest task as if the server had rendered it at `speed` pixels per second.
  fn finish_front(plan: &mut Plan, i: usize, speed: f32) {
    let t = plan.links[i].tasks[0];
    let job = plan.job.as_ref().unwrap().id;
    plan.on_done(i, job, t.id, t.count as f32 / speed, vec![0; t.count as usize * 3]);
  }

  /// A new job sends each server the scene and the job once, then a 256-pixel sample task. When a sample comes
  /// back, that server gets a full window of half-second tasks, and no second copy of the scene or the job.
  #[test]
  fn plan_starts_with_sample_tasks_then_sends_only_tasks() {
    let (mut plan, outs, _events) = plan_with(&[0.0, 0.0]);
    plan.start(1, Arc::new(vec![1, 2, 3]), test_camera(), 100, 100, 2);
    for out in &outs {
      // The scene once, the job once, then only the sample task.
      let sent = frames(out);
      assert!(matches!(sent[0], Msg::Scene { .. }) && matches!(sent[1], Msg::Job { .. }));
      assert_eq!(tasks_in(&sent).iter().map(|t| t.1).collect::<Vec<_>>(), vec![256]);
    }

    // The sample says server 0 does 1,000 pixels a second, so it gets a full window of half-second tasks
    // and no second copy of the scene or the job.
    finish_front(&mut plan, 0, 1000.0);
    let sent = frames(&outs[0]);
    assert_eq!(sent.len(), WINDOW);
    assert_eq!(tasks_in(&sent).iter().map(|t| t.1).collect::<Vec<_>>(), vec![500; WINDOW]);
    assert_eq!(plan.links[1].tasks.len(), 1); // Server 1's sample isn't back yet.
  }

  /// One task ten times slower than expected could be a busy moment and changes nothing. A second one in a row
  /// means the server got slow: the farm asks it to drop every task behind the one it is rendering and sends it
  /// nothing new until it answers.
  #[test]
  fn a_task_much_slower_than_expected_drops_the_queued_ones() {
    let (mut plan, outs, _events) = plan_with(&[0.0]);
    plan.start(1, Arc::new(vec![0]), test_camera(), 200, 200, 1);
    finish_front(&mut plan, 0, 1000.0); // Sample at 1,000 px/s, then a window of tasks.
    frames(&outs[0]);
    assert_eq!(plan.links[0].tasks.len(), WINDOW);

    finish_front(&mut plan, 0, 100.0); // Ten times slower than expected: could be a busy moment.
    assert!(frames(&outs[0]).iter().all(|m| !matches!(m, Msg::Drop { .. })));
    finish_front(&mut plan, 0, 100.0); // And again: the server really did get slow.
    let sent = frames(&outs[0]);
    let drops: Vec<&Vec<u32>> = sent.iter().filter_map(|m| if let Msg::Drop { tasks, .. } = m { Some(tasks) } else { None }).collect();
    assert_eq!(drops.len(), 1);
    // Everything behind the task it's rendering now, and nothing new until it answers.
    let queued: Vec<u32> = plan.links[0].tasks.iter().skip(1).map(|t| t.id).collect();
    assert_eq!(drops[0], &queued);
    assert!(tasks_in(&sent).is_empty());
    assert!(plan.links[0].dropping);
  }

  /// When one server holds all the remaining work and another sits idle, the farm asks the busy one for its
  /// last queued task, and the task it gives back goes to the idle server.
  #[test]
  fn dropped_tasks_go_to_a_server_with_room() {
    let (mut plan, outs, _events) = plan_with(&[0.0, 0.0]);
    plan.start(1, Arc::new(vec![0]), test_camera(), 100, 100, 1);
    // Server 0's sample comes back first, and it takes everything that's left in two big tasks.
    finish_front(&mut plan, 0, 10_000.0);
    assert_eq!(plan.job.as_ref().unwrap().unassigned(), 0);
    assert_eq!(plan.links[0].tasks.len(), 2);
    frames(&outs[0]);
    frames(&outs[1]);

    // Server 1's sample comes back and it's idle, so server 0 is asked for its last queued task.
    finish_front(&mut plan, 1, 10_000.0);
    let last = plan.links[0].tasks.back().unwrap().id;
    let to_0 = frames(&outs[0]);
    assert!(to_0.iter().any(|m| matches!(m, Msg::Drop { tasks, .. } if tasks == &vec![last])));

    // Server 0 gives it back, and it goes to server 1.
    plan.on_msg(0, Msg::Dropped { job: 1, tasks: vec![last] });
    assert!(!tasks_in(&frames(&outs[1])).is_empty());
    assert!(plan.links[0].tasks.iter().all(|t| t.id != last));
    assert_eq!(plan.links[0].dropped, 1);
    assert!(!plan.links[0].dropping);
  }

  /// If the task asked for had already started when the Drop arrived, the server answers with an empty Dropped
  /// list, the farm keeps waiting for that task's result, and it doesn't ask that server again for its one
  /// remaining task.
  #[test]
  fn a_task_that_already_started_is_not_given_back() {
    let (mut plan, outs, _events) = plan_with(&[0.0, 0.0]);
    plan.start(1, Arc::new(vec![0]), test_camera(), 100, 100, 1);
    finish_front(&mut plan, 0, 10_000.0);
    finish_front(&mut plan, 1, 10_000.0); // Server 1's sample makes the farm ask for server 0's last task.
    assert!(plan.links[0].dropping);
    frames(&outs[0]);

    // On the socket, server 0's result for the previous task always comes first (the worker sends it
    // before taking the next task off the queue), then the answer: too late, that task already started.
    finish_front(&mut plan, 0, 10_000.0);
    plan.on_msg(0, Msg::Dropped { job: 1, tasks: vec![] });
    assert_eq!(plan.links[0].tasks.len(), 1); // It's still rendering that task.
    assert_eq!(plan.links[0].dropped, 0);
    assert!(!plan.links[0].dropping);
    // Its only task is the one it's rendering, so the farm doesn't ask again.
    assert!(frames(&outs[0]).iter().all(|m| !matches!(m, Msg::Drop { .. })));
  }

  /// A whole job on a fast server and a slower one, each answering in time order: it renders its oldest task and
  /// gives back any queued task it is asked for, at once, the way a relay does. The job finishes as soon as the two
  /// servers together could finish it. A server that gives a task back must not take it straight back, or the idle
  /// server asks for it again and the two pass it back and forth without rendering it.
  #[test]
  fn a_job_finishes_without_passing_tasks_back_and_forth() {
    let speeds = [15_000.0, 6_000.0];
    let (mut plan, outs, _events) = plan_with(&speeds);
    plan.start(1, Arc::new(vec![0]), test_camera(), 200, 200, 1);
    let mut started = [(u32::MAX, 0.0f32); 2]; // each server's oldest task, and when it began rendering it
    let (mut now, mut drops) = (0.0f32, 0);
    while plan.job.is_some() {
      let mut asked = true;
      while asked && drops < 1000 {
        asked = false;
        for i in 0..2 {
          for msg in frames(&outs[i]) {
            if let Msg::Drop { job, tasks } = msg {
              let front = plan.links[i].tasks.front().map(|t| t.id); // the one it's rendering stays
              plan.on_msg(i, Msg::Dropped { job, tasks: tasks.into_iter().filter(|&t| Some(t) != front).collect() });
              (asked, drops) = (true, drops + 1);
            }
          }
        }
      }
      assert!(drops < 1000, "the servers passed tasks back and forth");

      // The task that finishes next, on either server.
      for i in 0..2 {
        if let Some(t) = plan.links[i].tasks.front().filter(|t| t.id != started[i].0) {
          started[i] = (t.id, now);
        }
      }
      let end = |i: usize| started[i].1 + plan.links[i].tasks[0].count as f32 / speeds[i];
      let i = (0..2).filter(|&i| !plan.links[i].tasks.is_empty()).min_by(|&a, &b| end(a).total_cmp(&end(b))).expect("work left");
      now = end(i);
      finish_front(&mut plan, i, speeds[i]);
    }
    assert!(now <= 1.02 * 40_000.0 / (speeds[0] + speeds[1]), "done at {now} s");
  }

  /// When a server is lost, every pixel it held goes back to the job's pool, some of it straight on to the
  /// other server, so no pixel is lost or counted twice.
  #[test]
  fn losing_a_server_hands_its_tasks_to_the_rest() {
    let (mut plan, outs, _events) = plan_with(&[1000.0, 1000.0]);
    plan.start(1, Arc::new(vec![0]), test_camera(), 300, 300, 1);
    frames(&outs[1]);
    let held = plan.links[0].queued_pixels();
    assert!(held > 0);
    let before = plan.job.as_ref().unwrap().unassigned();
    plan.lose(0, "test".into());
    assert!(plan.links[0].tasks.is_empty());
    // What it held is back in the pool, and some of it may already be on its way to server 1.
    let to_1: u64 = frames(&outs[1]).iter().map(|m| if let Msg::Task { count, .. } = m { *count as u64 } else { 0 }).sum();
    assert_eq!(plan.job.as_ref().unwrap().unassigned() + to_1, before + held);
  }

  /// A relay pays a round trip through the hub for every task, so a server with a long ping gets tasks of at
  /// least `PING_TIMES` its ping in work (a 0.3 s ping means 3 s tasks), and the largest task allowed grows by
  /// the same factor.
  #[test]
  fn tasks_are_longer_for_a_server_with_a_long_ping() {
    let mut relay = Link::new("render-1".into(), String::new());
    relay.speed = 10_000.0;
    // A relay's ping covers every call through the hub: 0.3 s means 3 s of work per task.
    relay.probe = Some(Probe { secs: 0.05, samples_per_sec: 100_000.0, ping_ms: 300.0, load: 0, os_load: -1.0 });
    assert_eq!(task_size(&relay, 1_000_000, 10_000.0, 100_000.0), 30_000);
    // The largest task allowed grows by the same factor, 3 s / 0.5 s = 6.
    relay.speed = 200_000.0;
    assert_eq!(task_size(&relay, 10_000_000, 200_000.0, 100_000.0), MAX_TASK as u32 * 6);
  }

  /// `name=address` gives a server the name the farm reports for it, which is how hub relays show up as
  /// render-1, render-2 and so on, and the server still connects and answers its probe.
  #[test]
  fn a_name_in_front_of_the_address_names_the_server() {
    let addr = server::spawn("127.0.0.1:0", 1).unwrap().to_string();
    let farm = Farm::start(&[format!("render-1={addr}")], None).unwrap();
    farm.probe();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
      assert!(Instant::now() < deadline, "no probe results");
      if let Ok(Event::Servers(infos)) = farm.events.recv_timeout(Duration::from_secs(1)) {
        assert_eq!(infos[0].name, "render-1");
        if infos[0].probe.is_some() {
          assert_eq!(infos[0].state, State::Ready);
          return;
        }
      }
    }
  }

  /// A result that arrives after its job was cancelled is dropped and produces no Pixels event, so a new job
  /// can't receive stale pixels.
  #[test]
  fn results_for_a_cancelled_job_are_ignored() {
    let (mut plan, outs, events) = plan_with(&[1000.0]);
    plan.start(1, Arc::new(vec![0]), test_camera(), 100, 100, 1);
    frames(&outs[0]);
    let t = plan.links[0].tasks[0];
    plan.cancel();
    assert!(plan.job.is_none());
    plan.on_done(0, 1, t.id, 0.1, vec![0; t.count as usize * 3]);
    assert!(events.try_iter().all(|e| !matches!(e, Event::Pixels { .. })));
  }

  /// When the next job's scene is a small change of the last one, a server that still has the last scene gets a
  /// patch against it, while a server without it gets the whole scene. The farm reports the patch size in a
  /// Delta event and keeps the base in its record of that server's scenes, as the server does.
  #[test]
  fn a_server_that_has_the_last_scene_gets_a_patch_of_it() {
    let (mut plan, outs, events) = plan_with(&[1000.0, 1000.0]);
    let mut job = scenes::benchmark();
    plan.start(1, Arc::new(job.scene.encode()), job.camera.clone(), 64, 48, 1);
    let Some(Msg::Scene { id: first, .. }) = frames(&outs[0]).into_iter().next() else { panic!("the scene goes first") };
    frames(&outs[1]);
    plan.links[1].scenes.clear(); // As if s1 had just connected and had no scenes.

    job.scene.shape_mut(2).transform_mut().set_translate(glam::Vec3::new(1.5, 0.5, 0.0));
    plan.start(2, Arc::new(job.scene.encode()), job.camera.clone(), 64, 48, 1);
    let patch = frames(&outs[0]).into_iter().find_map(|m| match m {
      Msg::Patch { base, bytes, .. } => Some((base, bytes.len())),
      Msg::Scene { .. } => panic!("s0 has the last scene, it gets a patch"),
      _ => None,
    });
    let (base, size) = patch.expect("a patch");
    assert_eq!(base, first);
    assert!(frames(&outs[1]).iter().any(|m| matches!(m, Msg::Scene { .. }))); // s1 doesn't have the base, so it gets the whole scene.
    assert!(events.try_iter().any(|e| matches!(e, Event::Delta { job: 2, patch, .. } if patch == size)));
    // And the farm's copy of s0's scenes kept the base, as the server does.
    assert!(plan.links[0].scenes.contains(&first));
  }

  /// End to end with a real local server: after a sphere is moved, the second render goes out as a patch, and
  /// the image still matches what one machine renders for the moved scene.
  #[test]
  fn a_moved_object_renders_like_one_machine_after_a_patch() {
    let a = server::spawn("127.0.0.1:0", 2).unwrap().to_string();
    let mut farm = Farm::start(&[a], Some(1)).unwrap();
    let (mut job, expected) = reference();
    assert!(render_on(&mut farm, &job).unwrap() == expected);
    job.scene.shape_mut(2).transform_mut().set_translate(glam::Vec3::new(1.5, 0.5, 0.0));
    let all: Vec<u32> = (0..job.width * job.height).collect();
    let moved = render_pixels(&job.scene, &job.camera, job.width, job.height, job.n, &all, 2);
    assert!(render_on(&mut farm, &job).unwrap() == moved);
  }

  /// Packed results are unpacked with the task's own slice of the order and arrive as ordinary Pixels events. A
  /// server whose packed data doesn't unpack is marked Down as broken, and its tasks go back to be shared out.
  #[test]
  fn packed_pixels_come_out_in_the_tasks_order_and_broken_ones_lose_the_server() {
    let (mut plan, outs, events) = plan_with(&[1000.0, 1000.0]);
    plan.start(1, Arc::new(vec![0]), test_camera(), 100, 100, 1);
    frames(&outs[0]);
    let t = plan.links[0].tasks[0];
    let idx = plan.job.as_ref().unwrap().order[t.start as usize..(t.start + t.count) as usize].to_vec();
    let rgb: Vec<u8> = (0..t.count * 3).map(|b| (b % 7) as u8).collect();
    plan.on_msg(0, Msg::Packed { job: 1, task: t.id, secs: 0.1, load: 0, bytes: pack::pack(&idx, &rgb) });
    let got = events.try_iter().find_map(|e| if let Event::Pixels { idx, rgb, .. } = e { Some((idx, rgb)) } else { None });
    assert_eq!(got, Some((idx, rgb)));

    // Server 1 sends data that doesn't unpack: it's let go, and its tasks go back to be shared out.
    let t = plan.links[1].tasks[0];
    plan.on_msg(1, Msg::Packed { job: 1, task: t.id, secs: 0.1, load: 0, bytes: vec![1, 2, 3] });
    assert!(matches!(&plan.links[1].state, State::Down(reason) if reason.contains("broken")));
    assert!(plan.links[1].tasks.is_empty());
  }
}
