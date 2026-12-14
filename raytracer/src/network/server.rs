use std::collections::VecDeque;
use std::io::{self, BufReader, Read};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Instant;

use crate::network::delta;
use crate::network::pack;
use crate::network::protocol::{KEEP, MAX_N, MAX_PIXELS, Msg, VERSION, invalid, read_msg, write_msg};
use crate::raytracer::camera::Camera;
use crate::raytracer::sampler::pixel_order;
use crate::raytracer::scene::Scene;
use crate::raytracer::trace::render_pixels;
use crate::scenes;

// a render server (Server 1, 2, 3 in the proposal's diagram). it keeps the scenes and jobs a client
// sends, renders the pixel arrays (tasks) it gets on all of its threads, and sends back the resolved
// pixels with the time they took. no password: it's meant to sit behind WireGuard, so bind it to the
// tunnel's address (e.g. 10.0.0.2:7878) and only peers on the VPN can reach it

// tasks waiting or rendering on this server, from every client: the server load it reports
static LOAD: AtomicU32 = AtomicU32::new(0);

// a job the server can render: the scene, the camera, and the shuffled pixel order tasks index into
struct ServerJob {
  scene: Arc<Scene>,
  camera: Camera,
  width: u32,
  height: u32,
  n: u32,
  order: Vec<u32>,
}

enum Work {
  Task { job: u32, task: u32, start: u32, count: u32 },
  Probe { size: u32 },
}

struct Queue {
  work: VecDeque<Work>,
  closed: bool, // the client is gone, the worker can stop
}

// what one connection's reader (takes messages in) and worker (renders) share
struct Connection {
  queue: Mutex<Queue>,
  wake: Condvar,
  out: Mutex<TcpStream>,
  jobs: Mutex<VecDeque<(u32, Arc<ServerJob>)>>,
}

// a server that runs until the program is stopped (cargo run --release -- server ADDR)
pub fn run(addr: &str, threads: usize) -> io::Result<()> {
  let listener = TcpListener::bind(addr)?;
  println!("render server on {} with {threads} thread{}", listener.local_addr()?, if threads == 1 { "" } else { "s" });
  serve(listener, threads, true);
  Ok(())
}

// a server on a background thread, for this machine's own share of a render and for the tests.
// port 0 means any free port; the address it really got is returned
pub fn spawn(addr: &str, threads: usize) -> io::Result<SocketAddr> {
  let listener = TcpListener::bind(addr)?;
  let bound = listener.local_addr()?;
  thread::spawn(move || serve(listener, threads, false));
  Ok(bound)
}

// every client gets its own thread
fn serve(listener: TcpListener, threads: usize, log: bool) {
  for stream in listener.incoming() {
    let Ok(stream) = stream else { continue };
    thread::spawn(move || {
      let peer = stream.peer_addr().map(|a| a.to_string()).unwrap_or_default();
      if log {
        println!("{peer} connected");
      }
      let result = handle(stream, threads);
      if log {
        match result {
          Ok(()) => println!("{peer} left"),
          Err(e) => println!("{peer} dropped: {e}"),
        }
      }
    });
  }
}

fn handle(stream: TcpStream, threads: usize) -> io::Result<()> {
  stream.set_nodelay(true)?; // tasks are small, don't wait to fill a packet
  let closer = stream.try_clone()?;
  let mut input = BufReader::new(stream.try_clone()?);
  match read_msg(&mut input)? {
    Msg::Hello { version } if version == VERSION => {}
    Msg::Hello { version } => return Err(invalid(format!("client is version {version}, this server is {VERSION}"))),
    _ => return Err(invalid("expected Hello first")),
  }

  let conn = Arc::new(Connection {
    queue: Mutex::new(Queue { work: VecDeque::new(), closed: false }),
    wake: Condvar::new(),
    out: Mutex::new(stream),
    jobs: Mutex::new(VecDeque::new()),
  });
  send(&conn, &Msg::Welcome { version: VERSION, threads: threads as u32 })?;

  let worker = {
    let conn = conn.clone();
    thread::spawn(move || work(&conn, threads))
  };
  let result = take_messages(&conn, &mut input);

  // the client is gone (or broke the rules): what's queued isn't wanted, the task rendering finishes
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

// the reader: scenes and jobs are kept, tasks go in the queue, drops come out of it
fn take_messages(conn: &Connection, input: &mut impl Read) -> io::Result<()> {
  let mut scenes: VecDeque<(u64, Arc<Scene>)> = VecDeque::new();
  let mut sources: VecDeque<(u64, Arc<Vec<u8>>)> = VecDeque::new(); // the same scenes' bytes, to apply patches to
  loop {
    let msg = match read_msg(input) {
      Ok(msg) => msg,
      Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()), // client hung up
      Err(e) => return Err(e),
    };

    match msg {
      Msg::Scene { id, bytes } => match Scene::decode(&bytes) {
        // the scene, and its bytes for the patches to come
        Ok(scene) => {
          keep(&mut scenes, id, Arc::new(scene));
          keep(&mut sources, id, Arc::new(bytes));
        }
        Err(e) => send(conn, &Msg::Error { text: format!("scene {id:x}: {e}") })?,
      },
      // a scene as a patch of one it has (delta.rs). the base moves to the back first, as in the
      // client's copy of this list (farm.rs), so it stays while patches of it come in
      Msg::Patch { id, base, bytes } => {
        let made = match sources.iter().find(|(s, _)| *s == base) {
          Some((_, b)) => delta::apply(b, &bytes).and_then(|s| Scene::decode(&s).map(|scene| (scene, s))),
          None => Err(format!("no scene {base:x}")),
        };
        match made {
          Ok((scene, bytes)) => {
            touch(&mut scenes, base);
            touch(&mut sources, base);
            keep(&mut scenes, id, Arc::new(scene));
            keep(&mut sources, id, Arc::new(bytes));
          }
          Err(e) => send(conn, &Msg::Error { text: format!("patch {id:x}: {e}") })?,
        }
      }

      Msg::Job { id, scene, camera, width, height, n, seed } => {
        let found = scenes.iter().find(|(s, _)| *s == scene).map(|(_, s)| s.clone());
        match (found, check_size(width, height, n)) {
          (Some(scene), Ok(())) => {
            // the same shuffled order the client built from the same seed
            let order = pixel_order(width * height, seed);
            keep(&mut conn.jobs.lock().unwrap(), id, Arc::new(ServerJob { scene, camera, width, height, n, order }));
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

      // only tasks still waiting can go, the one being rendered finishes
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

      // front of the queue, so the answer isn't held up by a long render
      Msg::Probe { size } => {
        conn.queue.lock().unwrap().work.push_front(Work::Probe { size });
        conn.wake.notify_one();
      }

      _ => return Err(invalid("a client can't send that")),
    }
  }
}

// adds (id, value), replacing an old one with that id, and forgets the oldest past KEEP
fn keep<K: PartialEq, T>(list: &mut VecDeque<(K, T)>, id: K, value: T) {
  list.retain(|(k, _)| *k != id);
  list.push_back((id, value));
  if list.len() > KEEP {
    list.pop_front();
  }
}

// moves an entry to the back, as if it had just come
fn touch<K: PartialEq, T>(list: &mut VecDeque<(K, T)>, id: K) {
  if let Some(entry) = list.iter().position(|(k, _)| *k == id).and_then(|i| list.remove(i)) {
    list.push_back(entry);
  }
}

fn check_size(width: u32, height: u32, n: u32) -> Result<(), String> {
  if width == 0 || height == 0 || width as u64 * height as u64 > MAX_PIXELS as u64 {
    return Err(format!("{width} x {height} pixels is too big"));
  }
  if n == 0 || n > MAX_N {
    return Err(format!("{n} x {n} samples per pixel is too many"));
  }
  Ok(())
}

// the worker: one item at a time, each rendered on all `threads`
fn work(conn: &Connection, threads: usize) {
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

    let reply = match next {
      Work::Task { job, task, start, count } => {
        let reply = render_task(conn, job, task, start, count, threads);
        LOAD.fetch_sub(1, Ordering::Relaxed);
        reply
      }
      Work::Probe { size } => probe(threads, size as usize),
    };
    if send(conn, &reply).is_err() {
      return;
    }
  }
}

fn render_task(conn: &Connection, job: u32, task: u32, start: u32, count: u32, threads: usize) -> Msg {
  let found = conn.jobs.lock().unwrap().iter().find(|(id, _)| *id == job).map(|(_, j)| j.clone());
  let Some(j) = found else {
    return Msg::Error { text: format!("task {task}: no job {job}") };
  };
  let (start, end) = (start as usize, start as usize + count as usize);
  if count == 0 || end > j.order.len() {
    return Msg::Error { text: format!("task {task}: pixels {start}..{end} are past the image") };
  }

  // compute time only, so the client's speed estimate doesn't include the network
  let began = Instant::now();
  let rgb = render_pixels(&j.scene, &j.camera, j.width, j.height, j.n, &j.order[start..end], threads);
  // packed (pack.rs) unless that isn't smaller: a few pixels spread over a big image
  let secs = began.elapsed().as_secs_f32();
  let bytes = pack::pack(&j.order[start..end], &rgb);
  if bytes.len() < rgb.len() {
    return Msg::Packed { job, task, secs, load: LOAD.load(Ordering::Relaxed), bytes };
  }
  Msg::Done { job, task, secs, load: LOAD.load(Ordering::Relaxed), rgb } // plain rgb when packing doesn't make it smaller
}

// the sample task: the whole benchmark scene (scenes.rs) on this server's threads
fn probe(threads: usize, size: usize) -> Msg {
  let job = scenes::probe(size);
  let pixels: Vec<u32> = (0..job.width * job.height).collect();
  let began = Instant::now();
  render_pixels(&job.scene, &job.camera, job.width, job.height, job.n, &pixels, threads);
  let secs = began.elapsed().as_secs_f32();
  let samples = pixels.len() as u32 * job.n * job.n;
  Msg::Probed { secs, samples, threads: threads as u32, load: LOAD.load(Ordering::Relaxed), os_load: os_load() }
}

// 1 minute load average on Linux (a Raspberry Pi), -1 where there's no /proc/loadavg (macOS)
fn os_load() -> f32 {
  std::fs::read_to_string("/proc/loadavg")
    .ok()
    .and_then(|text| text.split_whitespace().next()?.parse().ok())
    .unwrap_or(-1.0)
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;
  use std::io::Write;
  use crate::raytracer::sampler::pixel_order;

  /// Starts a server with `threads` render threads on a free local port and returns a client connection that
  /// has already done the Hello and Welcome handshake, along with the thread count the server announced.
  fn connect(threads: usize) -> (TcpStream, u32) {
    let addr = spawn("127.0.0.1:0", threads).unwrap();
    let mut stream = TcpStream::connect(addr).unwrap();
    write_msg(&mut stream, &Msg::Hello { version: VERSION }).unwrap();
    match read_msg(&mut stream).unwrap() {
      Msg::Welcome { version, threads } => {
        assert_eq!(version, VERSION);
        (stream, threads)
      }
      _ => panic!("expected Welcome"),
    }
  }

  /// Sends the benchmark scene as scene 42 and a job for it as job 1, with the given seed, and returns the job
  /// so the test can render the same pixels here.
  fn send_job(stream: &mut TcpStream, seed: u64) -> crate::raytracer::trace::Job {
    let job = scenes::benchmark();
    write_msg(stream, &Msg::Scene { id: 42, bytes: job.scene.encode() }).unwrap();
    let camera = job.camera.clone();
    write_msg(stream, &Msg::Job { id: 1, scene: 42, camera, width: job.width, height: job.height, n: job.n, seed }).unwrap();
    job
  }

  /// The Welcome a server answers with announces its number of render threads, which the farm uses to size
  /// tasks.
  #[test]
  fn welcome_says_how_many_threads() {
    let (_, threads) = connect(3);
    assert_eq!(threads, 3);
  }

  /// A task comes back packed, with the time it took, and unpacks to exactly the pixels this machine renders
  /// for the same slice of the pixel order.
  #[test]
  fn a_task_comes_back_as_the_pixels_this_machine_would_render() {
    let (mut stream, _) = connect(2);
    let job = send_job(&mut stream, 7);
    write_msg(&mut stream, &Msg::Task { job: 1, task: 5, start: 100, count: 300 }).unwrap();

    match read_msg(&mut stream).unwrap() {
      Msg::Packed { job: 1, task: 5, secs, bytes, .. } => {
        assert!(secs > 0.0);
        let order = pixel_order(job.width * job.height, 7);
        let local = render_pixels(&job.scene, &job.camera, job.width, job.height, job.n, &order[100..400], 1);
        assert_eq!(pack::unpack(&order[100..400], &bytes).unwrap(), local);
      }
      _ => panic!("expected Packed"),
    }
  }

  /// Ten tasks are queued on a one-thread server and tasks 2 to 9 are then dropped. Each task must come back
  /// exactly once, rendered or in the single Dropped reply; the reply may only list tasks that were asked for,
  /// and tasks 0 and 1 are always rendered.
  #[test]
  fn drop_takes_out_only_tasks_that_have_not_started() {
    let (mut stream, _) = connect(1);
    send_job(&mut stream, 1);
    // Ten tasks at once, then a Drop for the last eight.
    for task in 0..10 {
      write_msg(&mut stream, &Msg::Task { job: 1, task, start: task * 200, count: 200 }).unwrap();
    }
    write_msg(&mut stream, &Msg::Drop { job: 1, tasks: (2..10).collect() }).unwrap();

    // Every task comes back exactly once: rendered (Done or Packed), or in the Dropped list.
    let mut seen = vec![0; 10];
    let mut dropped_reply = false;
    while seen.iter().sum::<u32>() < 10 {
      match read_msg(&mut stream).unwrap() {
        Msg::Done { task, .. } | Msg::Packed { task, .. } => seen[task as usize] += 1,
        Msg::Dropped { job: 1, tasks } => {
          assert!(!dropped_reply);
          dropped_reply = true;
          assert!(tasks.iter().all(|&t| t >= 2), "{tasks:?}");
          for t in tasks {
            seen[t as usize] += 1;
          }
        }
        _ => panic!("unexpected message"),
      }
    }
    assert!(dropped_reply);
    assert_eq!(seen, vec![1; 10]);
    assert_eq!(seen[0] + seen[1], 2); // Tasks 0 and 1 were never asked to be dropped.
  }

  /// A Probe renders the benchmark scene and reports how long that took, how many samples it was and the
  /// server's thread count, which the farm turns into the server's speed.
  #[test]
  fn probe_reports_compute_time_and_samples() {
    let (mut stream, _) = connect(2);
    write_msg(&mut stream, &Msg::Probe { size: 0 }).unwrap();
    match read_msg(&mut stream).unwrap() {
      Msg::Probed { secs, samples, threads, .. } => {
        let bench = scenes::benchmark();
        assert_eq!(samples, bench.width * bench.height * bench.n * bench.n);
        assert!(secs > 0.0);
        assert_eq!(threads, 2);
      }
      _ => panic!("expected Probed"),
    }
  }

  /// A task for a job the server never got, or one whose pixels run past the end of the image, gets an Error
  /// message instead of a render or a crash.
  #[test]
  fn tasks_for_a_missing_job_or_past_the_image_are_errors() {
    let (mut stream, _) = connect(1);
    write_msg(&mut stream, &Msg::Task { job: 9, task: 1, start: 0, count: 10 }).unwrap();
    assert!(matches!(read_msg(&mut stream).unwrap(), Msg::Error { .. }));

    let job = send_job(&mut stream, 1);
    let past = job.width * job.height - 5;
    write_msg(&mut stream, &Msg::Task { job: 1, task: 2, start: past, count: 10 }).unwrap();
    assert!(matches!(read_msg(&mut stream).unwrap(), Msg::Error { .. }));
  }

  /// A job that names a scene the server doesn't have, or an image bigger than `MAX_PIXELS`, gets an Error
  /// message instead of being accepted.
  #[test]
  fn job_without_its_scene_or_too_big_is_an_error() {
    let (mut stream, _) = connect(1);
    let camera = scenes::benchmark().camera;
    write_msg(&mut stream, &Msg::Job { id: 1, scene: 5, camera: camera.clone(), width: 8, height: 8, n: 1, seed: 0 }).unwrap();
    assert!(matches!(read_msg(&mut stream).unwrap(), Msg::Error { .. }));

    write_msg(&mut stream, &Msg::Scene { id: 5, bytes: Scene::new().encode() }).unwrap();
    write_msg(&mut stream, &Msg::Job { id: 2, scene: 5, camera, width: 100_000, height: 100_000, n: 1, seed: 0 }).unwrap();
    assert!(matches!(read_msg(&mut stream).unwrap(), Msg::Error { .. }));
  }

  /// Something that connects without the farm's Hello, an HTTP request here, has its connection closed without
  /// an answer.
  #[test]
  fn a_stranger_is_hung_up_on() {
    let addr = spawn("127.0.0.1:0", 1).unwrap();
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
    // The server closes the connection instead of answering.
    let mut buf = [0u8; 16];
    assert_eq!(stream.read(&mut buf).unwrap_or(0), 0);
  }

  /// `keep` holds at most `KEEP` entries: storing an id again replaces its entry and moves it to the back, and
  /// a new id beyond the limit pushes out the oldest.
  #[test]
  fn keep_replaces_the_same_id_and_forgets_the_oldest() {
    let mut list = VecDeque::new();
    for id in 0..6 {
      keep(&mut list, id, id * 10);
    }
    keep(&mut list, 3, 99);
    let ids: Vec<i32> = list.iter().map(|(k, _)| *k).collect();
    assert_eq!(ids, vec![2, 4, 5, 3]);
    assert_eq!(list.back().unwrap().1, 99);
  }

  /// A Patch against a scene the server has (scene 42 with one sphere moved) makes a new scene, and a job on it
  /// renders exactly what the moved scene renders here. A patch against a scene the server doesn't have gets an
  /// Error.
  #[test]
  fn a_patch_of_a_scene_it_has_renders_the_scene_the_patch_makes() {
    let (mut stream, _) = connect(2);
    let job = send_job(&mut stream, 7); // Sent as scene 42.
    let mut moved = scenes::benchmark();
    moved.scene.shape_mut(2).transform_mut().set_translate(glam::Vec3::new(1.5, 0.5, 0.0)); // Moves the red ball up.
    let patch = delta::diff(&job.scene.encode(), &moved.scene.encode()).unwrap().patch;
    write_msg(&mut stream, &Msg::Patch { id: 43, base: 42, bytes: patch }).unwrap();
    let camera = job.camera.clone();
    write_msg(&mut stream, &Msg::Job { id: 2, scene: 43, camera, width: job.width, height: job.height, n: job.n, seed: 7 }).unwrap();
    write_msg(&mut stream, &Msg::Task { job: 2, task: 1, start: 0, count: 500 }).unwrap();
    match read_msg(&mut stream).unwrap() {
      Msg::Packed { job: 2, bytes, .. } => {
        let order = pixel_order(job.width * job.height, 7);
        let rgb = pack::unpack(&order[..500], &bytes).unwrap();
        assert_eq!(rgb, render_pixels(&moved.scene, &moved.camera, job.width, job.height, job.n, &order[..500], 1));
      }
      _ => panic!("expected Packed"),
    }
    // A patch of a scene the server doesn't have.
    write_msg(&mut stream, &Msg::Patch { id: 44, base: 99, bytes: vec![0; 20] }).unwrap();
    assert!(matches!(read_msg(&mut stream).unwrap(), Msg::Error { .. }));
  }

  /// `touch` moves an entry to the back without replacing it, so a base scene that patches keep arriving for
  /// isn't the one pushed out when a new scene comes in.
  #[test]
  fn touch_keeps_a_base_from_being_forgotten() {
    let mut list = VecDeque::new();
    for id in 1..=4 {
      keep(&mut list, id, ());
    }
    touch(&mut list, 1); // Patches of scene 1 keep coming in.
    keep(&mut list, 5, ());
    assert_eq!(list.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [3, 4, 1, 5]);
  }

  /// A task too small for packing to help (two pixels, six bytes) comes back as a plain Done with the raw
  /// pixels.
  #[test]
  fn a_task_too_small_to_pack_comes_back_as_it_is() {
    let (mut stream, _) = connect(1);
    let job = send_job(&mut stream, 7);
    // 6 bytes of pixels, while zlib's header and checksum alone take 6.
    write_msg(&mut stream, &Msg::Task { job: 1, task: 1, start: 0, count: 2 }).unwrap();
    match read_msg(&mut stream).unwrap() {
      Msg::Done { job: 1, task: 1, rgb, .. } => {
        let order = pixel_order(job.width * job.height, 7);
        assert_eq!(rgb, render_pixels(&job.scene, &job.camera, job.width, job.height, job.n, &order[..2], 1));
      }
      _ => panic!("expected Done"),
    }
  }
}
