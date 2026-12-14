use std::io::{self, BufRead}; // the yes / no answer when no server can render
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::network::farm::{Event, Farm, ServerInfo, State};
use crate::network::hub; // relays to the render servers behind the hub
use crate::network::protocol::with_port;
use crate::network::server;
use crate::raytracer::film::Film;
use crate::raytracer::threads;
use crate::raytracer::trace::{self, Job}; // rendering on this machine alone
use crate::scenes;

// the final project's command line, everything after "cargo run --release --". no arguments at all
// still renders the images like every stage before (main.rs)
const USAGE: &str = "\
usage: cargo run --release -- COMMAND
  server [ADDR] [--threads N]              render server on ADDR, e.g. its WireGuard address 10.0.0.2:7878
                                           (default 127.0.0.1:7878, port 7878 if left out)
  probe --servers A,B [--local]            sample task on every server: compute time, ping and load
  render N [--servers A,B] [--no-local]    final scene N (7-12) on the servers and this machine
           [--out FILE]
  view [N] [--servers A,B] [--no-local]    preview window for scene N (10 if left out), Enter renders it
  --hub ADDR                               (probe, render, view) every render server the hub at ADDR knows,
                                           e.g. 10.20.0.1:8000 over WireGuard (port 8000 if left out)
  job DATA OUTPUT [PROGRESS]               one job file, the way a render server runs it (job/run.rs)
  demo                                     option d demo on this machine: one scene with each effect off and on,
                                           then the noise-versus-samples strip (scenes.rs)
render and view ask whether to go on with this machine alone when the hub, or every server asked for,
doesn't answer";

// false when there's nothing on the command line, so main renders the images itself
pub fn run() -> bool {
  let args: Vec<String> = std::env::args().skip(1).collect();
  let Some(command) = args.first() else { return false };
  // a render server's run_command (final-project/server): paths, not options, follow
  if command == "job" {
    std::process::exit(crate::job::run::main(&args[1..]));
  }
  let opts = match Options::parse(&args[1..]) {
    Ok(opts) => opts,
    Err(e) => {
      eprintln!("{e}\n{USAGE}");
      return true;
    }
  };

  match command.as_str() {
    "server" => {
      let addr = with_port(opts.addr.as_deref().unwrap_or("127.0.0.1"));
      let threads = opts.threads.unwrap_or_else(threads::core_count);
      if let Err(e) = server::run(&addr, threads) {
        eprintln!("can't start a server on {addr}: {e}");
      }
    }
    "probe" => probe(&opts),
    "render" => render(&opts),
    "view" => view(&opts),
    "demo" => demo(),
    _ => eprintln!("{USAGE}"),
  }
  hub::finish(); // jobs done through the hub come off the render servers before the program ends
  true
}

struct Options {
  number: Option<u32>,  // scene number
  addr: Option<String>, // server address
  servers: Vec<String>,
  local: Option<bool>, // --local / --no-local
  threads: Option<usize>,
  out: Option<String>,
  hub: Option<String>, // the hub's address
}

impl Options {
  fn parse(args: &[String]) -> Result<Options, String> {
    let mut opts = Options { number: None, addr: None, servers: Vec::new(), local: None, threads: None, out: None, hub: None };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
      match arg.as_str() {
        "--servers" => {
          let list = args.next().ok_or("--servers needs a list like 10.0.0.2,10.0.0.3")?;
          opts.servers = list.split(',').filter(|s| !s.is_empty()).map(String::from).collect();
        }
        "--local" => opts.local = Some(true),
        "--no-local" => opts.local = Some(false),
        "--threads" => opts.threads = Some(args.next().and_then(|s| s.parse().ok()).ok_or("--threads needs a number")?),
        "--out" => opts.out = Some(args.next().ok_or("--out needs a file name")?.clone()),
        "--hub" => opts.hub = Some(args.next().ok_or("--hub needs an address like 10.20.0.1:8000")?.clone()),
        other if other.starts_with("--") => return Err(format!("unknown option {other}")),
        other => match other.parse::<u32>() {
          Ok(n) if opts.number.is_none() => opts.number = Some(n),
          _ => opts.addr = Some(other.to_string()),
        },
      }
    }
    Ok(opts)
  }

  // this machine renders too unless --no-local (probe only with --local)
  fn local_threads(&self, default: bool) -> Option<usize> {
    self.local.unwrap_or(default).then(threads::thread_count)
  }
}

fn start_farm(opts: &Options, local_default: bool) -> Option<Farm> {
  let local = opts.local_threads(local_default);
  // every render server the hub knows joins in, each through a relay on this machine (hub.rs)
  let mut servers = opts.servers.clone();
  if let Some(addr) = &opts.hub {
    match hub::relays(addr) {
      Ok(relays) => servers.extend(relays),
      Err(e) => {
        eprintln!("can't use the hub at {addr}: {e}");
        return None;
      }
    }
  }
  if servers.is_empty() && local.is_none() { // servers has the hub's relays in it too
    eprintln!("no servers to use: add --servers A,B or --hub ADDR (or --local)");
    return None;
  }
  match Farm::start(&servers, local) {
    Ok(farm) => Some(farm),
    Err(e) => {
      eprintln!("can't start the local server: {e}");
      None
    }
  }
}

// waits until every server has answered its sample task or is down, at most `limit`
// (all of its probes, small to large, so the speeds are the real ones)
fn wait_for_probes(farm: &Farm, limit: Duration) -> Vec<ServerInfo> {
  let deadline = Instant::now() + limit;
  let mut infos = Vec::new();
  while Instant::now() < deadline {
    if let Ok(Event::Servers(latest)) = farm.events.recv_timeout(Duration::from_millis(100)) {
      infos = latest;
      if infos.iter().all(|s| (s.probe.is_some() && !s.probing) || matches!(s.state, State::Down(_))) {
        break;
      }
    }
  }
  infos
}

fn state_text(state: &State) -> String {
  match state {
    State::Connecting => "connecting".to_string(),
    State::Ready => "ready".to_string(),
    State::Down(reason) => format!("down ({reason})"),
  }
}

// 1234567 -> "1.2 M", 4200 -> "4.2 k"
fn short(n: f64) -> String {
  if n >= 1e6 {
    format!("{:.1} M", n / 1e6)
  } else if n >= 1e3 {
    format!("{:.1} k", n / 1e3)
  } else {
    format!("{n:.0}")
  }
}

fn print_probes(infos: &[ServerInfo]) {
  println!("{:<22} {:>7} {:>9} {:>11} {:>9} {:>6} {:>8}", "server", "threads", "sample", "rays/s", "ping", "load", "os load");
  for s in infos {
    match (&s.state, s.probe) {
      (State::Ready, Some(p)) => {
        let os = if p.os_load < 0.0 { "-".to_string() } else { format!("{:.2}", p.os_load) };
        let sample = format!("{:.0} ms", p.secs * 1000.0);
        println!("{:<22} {:>7} {:>9} {:>11} {:>6.1} ms {:>6} {:>8}", s.name, s.threads, sample, short(p.samples_per_sec as f64), p.ping_ms, p.load, os);
      }
      (state, _) => println!("{:<22} {}", s.name, state_text(state)),
    }
  }
}

fn probe(opts: &Options) {
  let Some(farm) = start_farm(opts, false) else { return };
  farm.probe();
  print_probes(&wait_for_probes(&farm, Duration::from_secs(15)));
}

fn render(opts: &Options) {
  let number = opts.number.unwrap_or(10);
  let Some((job, file)) = scenes::final_scene(number) else {
    eprintln!("there is no final scene {number}, they are 7-12");
    return;
  };
  let path = opts.out.clone().unwrap_or_else(|| file.to_string()); // where the image goes, from the farm or from render_here
  let alone = format!("render scene {number} on this machine alone instead?"); // asked when no server can take part
  let Some(mut farm) = start_farm(opts, true) else {
    // no connection to the hub (the line above says why): this machine alone, if the user wants that
    if asked_for_servers(opts) && ask(&alone, &mut io::stdin().lock()) {
      render_here(number, &job, &path);
    }
    return;
  };

  // sample task first, so the first pixel arrays already fit each server
  farm.probe();
  let infos = wait_for_probes(&farm, Duration::from_secs(15)); // kept for the check below
  print_probes(&infos);
  // none of the render servers asked for answered: this machine alone, if the user wants that
  if let Some(why) = none_answered(opts, &infos, opts.local_threads(true).is_some()) {
    eprintln!("{why}");
    if ask(&alone, &mut io::stdin().lock()) {
      drop(farm);
      render_here(number, &job, &path);
    }
    return;
  }

  let scene = Arc::new(job.scene.encode());
  println!(
    "scene {number}: {} x {}, {} samples per pixel, {:.1} KB sent once to each server",
    job.width, job.height, job.n * job.n, scene.len() as f64 / 1024.0
  );
  let id = farm.render(scene, job.camera.clone(), job.width, job.height, job.n);

  let mut film = Film::new(job.width, job.height);
  let total = job.width as u64 * job.height as u64;
  let mut got = 0;
  let mut servers: Vec<ServerInfo> = Vec::new();
  let mut last_line = Instant::now();
  loop {
    match farm.events.recv() {
      Ok(Event::Pixels { job: j, idx, rgb }) if j == id => {
        for (k, &i) in idx.iter().enumerate() {
          film.set_pixel(i % job.width, i / job.width, (rgb[3 * k], rgb[3 * k + 1], rgb[3 * k + 2]));
        }
        got += idx.len() as u64;
        if last_line.elapsed() > Duration::from_secs(1) {
          let speeds: Vec<String> = servers.iter().filter(|s| s.speed > 0.0).map(|s| format!("{} {} px/s", s.name, short(s.speed as f64))).collect();
          println!("{:5.1}%   {}", 100.0 * got as f64 / total as f64, speeds.join(", "));
          last_line = Instant::now();
        }
      }
      Ok(Event::Servers(infos)) => servers = infos,
      Ok(Event::Done { job: j, secs }) if j == id => {
        println!("done in {secs:.1} s");
        break;
      }
      Ok(Event::Failed { job: j, reason }) if j == id => {
        eprintln!("render failed: {reason}");
        return;
      }
      // a server that has a scene sent before gets only a patch of it (delta.rs)
      Ok(Event::Delta { job: j, scene, patch, moves }) if j == id => {
        println!("a server with the scene sent before gets a {patch} byte patch of it ({moves} moved by a matrix), not {:.1} KB",
          scene as f64 / 1024.0);
      }
      Ok(_) => {}
      Err(_) => {
        eprintln!("the render farm stopped");
        return;
      }
    }
  }
  // the last server numbers come right after Done
  if let Ok(Event::Servers(infos)) = farm.events.recv_timeout(Duration::from_millis(200)) {
    servers = infos;
  }

  println!("{:<22} {:>9} {:>6} {:>6} {:>8} {:>12}", "server", "pixels", "share", "tasks", "dropped", "speed");
  for s in &servers {
    let share = 100.0 * s.pixels as f64 / total as f64;
    println!("{:<22} {:>9} {:>5.1}% {:>6} {:>8} {:>7} px/s", s.name, short(s.pixels as f64), share, s.tasks, s.dropped, short(s.speed as f64));
  }

  match film.save(&path) {
    Ok(()) => println!("wrote {path}"),
    Err(e) => eprintln!("couldn't save {path}: {e}"),
  }
}

#[cfg(feature = "viewer")]
fn view(opts: &Options) {
  let Some(farm) = preview_farm(opts) else { return }; // a farm with a server that answers, or this machine alone
  crate::viewer::open(opts.number.unwrap_or(10), farm);
}

#[cfg(not(feature = "viewer"))]
fn view(_: &Options) {
  eprintln!("this build has no viewer (it was built with --no-default-features)");
}

// the preview's farm. when render servers were asked for, one has to answer before the window
// opens; if none does (or the hub doesn't), a farm of this machine alone, if the user wants that
#[cfg(feature = "viewer")]
fn preview_farm(opts: &Options) -> Option<Farm> {
  let farm = start_farm(opts, true);
  if !asked_for_servers(opts) {
    return farm;
  }
  if let Some(farm) = farm {
    farm.probe();
    let infos = wait_for_probes(&farm, Duration::from_secs(15));
    let Some(why) = none_answered(opts, &infos, opts.local_threads(true).is_some()) else { return Some(farm) };
    eprintln!("{why}");
  }
  if !ask("open the preview with this machine rendering alone instead?", &mut io::stdin().lock()) {
    return None;
  }
  match Farm::start(&[], Some(threads::thread_count())) {
    Ok(farm) => Some(farm),
    Err(e) => {
      eprintln!("can't start the local server: {e}");
      None
    }
  }
}

// ---- when no render server can take part ----

// --hub or --servers: render servers were asked for
fn asked_for_servers(opts: &Options) -> bool {
  opts.hub.is_some() || !opts.servers.is_empty()
}

// why, when render servers were asked for and none of them answered its sample task. infos come in
// Farm::start's order: this machine's own server first when it's in the farm (`local`), so it's skipped by
// place, not by name (a hub server can be called "local" too, try-local.sh's is)
fn none_answered(opts: &Options, infos: &[ServerInfo], local: bool) -> Option<String> {
  let asked = infos.get(local as usize..).unwrap_or_default();
  if !asked_for_servers(opts) || asked.iter().any(|s| s.state == State::Ready && s.probe.is_some()) {
    return None;
  }
  if asked.is_empty() {
    let hub = opts.hub.as_ref().map_or(String::new(), |addr| format!(" to the hub at {addr}"));
    return Some(format!("no render server is connected{hub}"));
  }
  let servers: Vec<String> = asked.iter().map(|s| {
    let why = match &s.state {
      State::Down(reason) => reason.as_str(),
      State::Connecting => "still connecting",
      State::Ready => "no answer to its sample task",
    };
    format!("{} ({why})", s.name)
  }).collect();
  Some(format!("none of the render servers answered: {}", servers.join(", ")))
}

// the question on stderr, the answer from input: Enter or y is yes. n, anything else, or no answer at all
// (no terminal, the input just ends) is no
fn ask(question: &str, input: &mut impl BufRead) -> bool {
  eprint!("{question} [Y/n] ");
  let mut answer = String::new();
  match input.read_line(&mut answer) {
    Ok(0) | Err(_) => {
      eprintln!("no answer, so no");
      false
    }
    Ok(_) => matches!(answer.trim().to_lowercase().as_str(), "" | "y" | "yes"),
  }
}

// the plain render, no farm: every core of this machine, the way main.rs renders images 7-10, with a line
// a second on how far it got (scene 11 takes minutes on one machine)
fn render_here(number: u32, job: &Job, path: &str) {
  let threads = threads::core_count();
  println!("scene {number}: {} x {}, {} samples per pixel, on this machine's {threads} threads", job.width, job.height, job.n * job.n);
  let began = Instant::now();
  let mut last_line = Instant::now();
  let rgb = render_rows(job, threads, |done| {
    if last_line.elapsed() > Duration::from_secs(1) {
      println!("{:5.1}%", 100.0 * done);
      last_line = Instant::now();
    }
  });
  println!("done in {:.1} s", began.elapsed().as_secs_f32());

  let mut film = Film::new(job.width, job.height);
  for (i, c) in rgb.chunks(3).enumerate() {
    let i = i as u32;
    film.set_pixel(i % job.width, i / job.width, (c[0], c[1], c[2]));
  }
  match film.save(path) {
    Ok(()) => println!("wrote {path}"),
    Err(e) => eprintln!("couldn't save {path}: {e}"),
  }
}

// every pixel's 3 bytes, row after row, a band of rows at a time so done(fraction) can say how far it got.
// a pixel is the same whichever thread or band renders it (sampler.rs), so this is render_image's picture
fn render_rows(job: &Job, threads: usize, mut done: impl FnMut(f64)) -> Vec<u8> {
  let band = (job.height / 20).max(1);
  let mut rgb = Vec::with_capacity(job.width as usize * job.height as usize * 3);
  for y in (0..job.height).step_by(band as usize) {
    let end = (y + band).min(job.height);
    let pixels: Vec<u32> = (y * job.width..end * job.width).collect();
    rgb.extend(trace::render_pixels(&job.scene, &job.camera, job.width, job.height, job.n, &pixels, threads));
    done(end as f64 / job.height as f64);
  }
  rgb
}

// the option d demo on every core of this machine: scenes.rs's six renders, one scene with each effect off
// and on, then the strip, the same close-up at n = 1, 2, 4, 8 and 16 side by side with a white gap between
fn demo() {
  let threads = threads::core_count();
  for (job, path) in scenes::demo_set() {
    println!("{path}: {} x {}, {} samples per pixel", job.width, job.height, job.n * job.n);
    save(&trace::render_image(&job, threads), path);
  }

  const GAP: u32 = 8;
  let panels: Vec<Job> = scenes::STRIP_N.into_iter().map(scenes::strip_panel).collect();
  let (w, h) = (panels[0].width, panels[0].height);
  let count = panels.len() as u32;
  let mut strip = Film::new(count * w + (count - 1) * GAP, h);
  for (k, job) in panels.iter().enumerate() {
    println!("strip: n = {}, {} samples per pixel", job.n, job.n * job.n);
    let left = k as u32 * (w + GAP); // where this panel starts
    let pixels: Vec<u32> = (0..w * h).collect();
    let rgb = trace::render_pixels(&job.scene, &job.camera, w, h, job.n, &pixels, threads);
    for (i, c) in rgb.chunks(3).enumerate() {
      let i = i as u32;
      strip.set_pixel(left + i % w, i / w, (c[0], c[1], c[2]));
    }
    // the gap after it, none after the last
    if k + 1 < panels.len() {
      for x in left + w..left + w + GAP {
        for y in 0..h {
          strip.set_pixel(x, y, (255, 255, 255));
        }
      }
    }
  }
  save(&strip, "demo7-noise-strip.png");
}

fn save(film: &Film, path: &str) {
  match film.save(path) {
    Ok(()) => println!("wrote {path}"),
    Err(e) => eprintln!("couldn't save {path}: {e}"),
  }
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;

  /// Splits a command line on whitespace and parses it the way `run` parses the real arguments.
  fn parse(line: &str) -> Result<Options, String> {
    let args: Vec<String> = line.split_whitespace().map(String::from).collect();
    Options::parse(&args)
  }

  /// A scene number, a server list, `--no-local` and `--out` are each picked out of one command line, and a
  /// bare argument that isn't a number is taken as the address for the `server` command.
  #[test]
  fn options_pick_out_the_number_the_address_and_the_flags() {
    let opts = parse("11 --servers 10.0.0.2,10.0.0.3:9000 --no-local --out x.png").unwrap();
    assert_eq!(opts.number, Some(11));
    assert_eq!(opts.servers, vec!["10.0.0.2", "10.0.0.3:9000"]);
    assert_eq!(opts.local, Some(false));
    assert_eq!(opts.out.as_deref(), Some("x.png"));

    let opts = parse("10.0.0.2:7878 --threads 4").unwrap();
    assert_eq!(opts.addr.as_deref(), Some("10.0.0.2:7878"));
    assert_eq!(opts.threads, Some(4));
    assert_eq!(opts.number, None);
  }

  /// `--hub` keeps the address that follows it and leaves the scene number alone. Without an address after it,
  /// parsing fails rather than ignoring the flag.
  #[test]
  fn hub_option_takes_an_address() {
    let opts = parse("10 --hub 10.20.0.1:8000 --no-local").unwrap();
    assert_eq!(opts.hub.as_deref(), Some("10.20.0.1:8000"));
    assert_eq!(opts.number, Some(10));
    assert!(parse("--hub").is_err());
  }

  /// Options that need a value but get none (or one that doesn't parse), and options the parser doesn't know,
  /// are reported as errors instead of being skipped.
  #[test]
  fn bad_options_are_errors() {
    assert!(parse("--servers").is_err());
    assert!(parse("--threads lots").is_err());
    assert!(parse("--fast").is_err());
  }

  /// Without `--local` or `--no-local`, `render` and `view` put this machine in the farm and `probe` leaves it
  /// out; `--local` puts it in for `probe` too.
  #[test]
  fn local_defaults_differ_by_command() {
    let none = parse("").unwrap();
    assert!(none.local_threads(true).is_some()); // Render and view use this machine by default.
    assert!(none.local_threads(false).is_none()); // Probe doesn't, unless asked to.
    assert!(parse("--local").unwrap().local_threads(false).is_some());
  }

  /// `short` leaves numbers under a thousand as they are and shortens bigger ones to one decimal with a `k` or
  /// `M`, as the progress lines print them.
  #[test]
  fn short_numbers() {
    assert_eq!(short(950.0), "950");
    assert_eq!(short(4200.0), "4.2 k");
    assert_eq!(short(1_240_000.0), "1.2 M");
  }

  /// The `ServerInfo` the farm would report for one server. `answered` decides whether it has a probe result,
  /// meaning it answered its sample task.
  fn server(name: &str, state: State, answered: bool) -> ServerInfo {
    let probe = answered.then_some(crate::network::farm::Probe { secs: 0.01, samples_per_sec: 1e6, ping_ms: 1.0, load: 0, os_load: -1.0 });
    ServerInfo { name: name.to_string(), state, threads: 4, probe, probing: false, speed: 0.0, pixels: 0, tasks: 0, queued: 0, dropped: 0 }
  }

  /// `none_answered` only reports a problem when `--hub` or `--servers` asked for render servers and none of
  /// them answered its sample task. It names an empty hub, gives each server's reason when they are down or
  /// silent, and skips this machine's own server by its position in the list, so a hub server that happens to
  /// be called "local" still counts.
  #[test]
  fn no_server_answering_counts_only_when_servers_were_asked_for() {
    let local = server("local", State::Ready, true);
    let down = server("render-1", State::Down("server said: render-1 through the hub: 502 no route".into()), false);
    let up = server("render-2", State::Ready, true);

    let hub = parse("10 --hub 10.20.0.1:8000").unwrap();
    assert_eq!(none_answered(&hub, &[local.clone()], true).as_deref(), Some("no render server is connected to the hub at 10.20.0.1:8000"));
    assert_eq!(none_answered(&hub, &[], true).as_deref(), Some("no render server is connected to the hub at 10.20.0.1:8000"));
    let why = none_answered(&hub, &[local.clone(), down.clone()], true).unwrap();
    assert!(why.contains("render-1 (server said: render-1 through the hub: 502 no route)"), "{why}");
    assert_eq!(none_answered(&hub, &[local.clone(), down, up], true), None);
    // With --no-local the first entry is a hub server, whatever it is called (try-local.sh calls its one "local").
    assert_eq!(none_answered(&hub, &[local.clone()], false), None);

    let direct = parse("10 --servers 10.0.0.2").unwrap();
    let silent = server("10.0.0.2", State::Ready, false); // Connected, but it never answered its sample task.
    assert!(none_answered(&direct, &[local.clone(), silent], true).unwrap().contains("no answer to its sample task"));
    assert_eq!(none_answered(&parse("10").unwrap(), &[local], true), None); // Nothing asked for: rendering here is the plan.
  }

  /// The fallback question takes Enter, `y` and `yes` (in any case, with spaces around it) as yes and anything
  /// else as no. An input that ends without a line, which is what happens when there's no terminal to answer
  /// from, also counts as no.
  #[test]
  fn enter_or_y_is_yes_and_no_answer_is_no() {
    let says = |typed: &str| ask("render scene 10 on this machine alone instead?", &mut typed.as_bytes());
    assert!(says("\n"));
    assert!(says("y\n"));
    assert!(says(" Yes \n"));
    assert!(!says("n\n"));
    assert!(!says("no\n"));
    assert!(!says("later\n"));
    assert!(!says("")); // No terminal: the input ends without a line.
  }

  /// Rendering on this machine alone goes band by band so it can report progress. The bands together must be
  /// exactly the image `render_pixels` makes in one call, and the last progress report must be 1.0.
  #[test]
  fn rendering_here_in_bands_gives_the_same_pixels() {
    let job = scenes::benchmark();
    let mut fractions = Vec::new();
    let rgb = render_rows(&job, 2, |done| fractions.push(done));
    let all: Vec<u32> = (0..job.width * job.height).collect();
    assert_eq!(rgb, trace::render_pixels(&job.scene, &job.camera, job.width, job.height, job.n, &all, 2));
    assert_eq!(fractions.len(), 24); // The benchmark's 48 rows, in bands of 2 (height / 20).
    assert_eq!(fractions.last(), Some(&1.0));
  }
}
