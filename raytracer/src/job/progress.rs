use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;

// how often the file is rewritten at most while rendering, the server reads it whenever the hub asks
const EVERY: Duration = Duration::from_millis(250);
// a line in the log every 10%
const STEPS: u64 = 10;

// the progress file the render server gave (its <job>/progress), JSON, rewritten as the job goes:
//   {"phase":"rendering","done":230400,"total":921600,"percent":25.0,"secs":1.4,"rate":184320.0,"eta":3.75,"threads":8}
#[derive(Serialize)]
struct Snapshot {
  phase: &'static str, // loading, rendering, writing, done
  done: u64,           // pixels finished
  total: u64,          // pixels in the job
  percent: f32,
  secs: f32,           // since the job started, loading the scene included
  rate: f32,           // pixels a second since rendering started
  eta: Option<f32>,    // seconds left at that rate, none until there is one
  threads: usize,
}

// the render threads count into it, one of them rewrites the file now and then
pub struct Progress {
  path: Option<PathBuf>, // none: no third argument, nobody's asking
  total: u64,
  threads: usize,
  start: Instant,                 // the job's start
  rendering: OnceLock<Instant>,   // when rendering started
  phase: Mutex<&'static str>,
  done: AtomicU64,
  logged: AtomicU64,              // last 10% step printed
  last: Mutex<Instant>,           // when the file was last written
}

impl Progress {
  // the job starts with loading the scene
  pub fn new(path: Option<PathBuf>, total: u64, threads: usize) -> Self {
    let now = Instant::now();
    let progress = Progress {
      path, total, threads,
      start: now,
      rendering: OnceLock::new(),
      phase: Mutex::new("loading"),
      done: AtomicU64::new(0),
      logged: AtomicU64::new(0),
      last: Mutex::new(now),
    };
    progress.write(0);
    progress
  }

  pub fn rendering(&self) {
    let _ = self.rendering.set(Instant::now());
    self.phase("rendering");
  }

  pub fn writing(&self) {
    self.phase("writing");
  }

  pub fn done(&self) {
    self.phase("done");
  }

  // seconds spent rendering so far
  pub fn render_secs(&self) -> f64 {
    self.rendering.get().map_or(0.0, |t| t.elapsed().as_secs_f64())
  }

  // a thread finished n more pixels
  pub fn add(&self, n: usize) {
    let done = self.done.fetch_add(n as u64, Ordering::Relaxed) + n as u64;

    // the thread that crosses a 10% step prints it
    let step = done * STEPS / self.total.max(1);
    let logged = self.logged.load(Ordering::Relaxed);
    if step > logged && self.logged.compare_exchange(logged, step, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
      println!("{}", self.describe(done));
    }

    // whoever gets the lock writes the file, the others go back to rendering instead of waiting
    if let Ok(mut last) = self.last.try_lock() {
      if last.elapsed() >= EVERY {
        *last = Instant::now();
        self.write(done);
      }
    }
  }

  fn phase(&self, phase: &'static str) {
    *self.phase.lock().unwrap() = phase;
    self.write(self.done.load(Ordering::Relaxed));
  }

  fn snapshot(&self, done: u64) -> Snapshot {
    let secs = self.render_secs();
    let rate = if secs > 0.0 { done as f64 / secs } else { 0.0 };
    let eta = (rate > 0.0).then(|| (self.total.saturating_sub(done)) as f64 / rate);
    Snapshot {
      phase: *self.phase.lock().unwrap(),
      done,
      total: self.total,
      percent: (done as f64 * 1000.0 / self.total.max(1) as f64).round() as f32 / 10.0,
      secs: (self.start.elapsed().as_secs_f64() * 100.0).round() as f32 / 100.0,
      rate: rate.round() as f32,
      eta: eta.map(|e| (e * 100.0).round() as f32 / 100.0),
      threads: self.threads,
    }
  }

  // rendering  30%  276480/921600 pixels  1.90 s  145516 pixels/s  4.43 s left
  fn describe(&self, done: u64) -> String {
    let s = self.snapshot(done);
    let left = s.eta.map_or(String::new(), |eta| format!("  {eta:.2} s left"));
    format!("{} {:5.1}%  {}/{} pixels  {:.2} s  {:.0} pixels/s{left}", s.phase, s.percent, s.done, s.total, s.secs, s.rate)
  }

  // a copy renamed over, so the server never reads half of it
  fn write(&self, done: u64) {
    let Some(path) = &self.path else { return };
    let Ok(text) = serde_json::to_string(&self.snapshot(done)) else { return };
    let tmp = path.with_extension("tmp");
    if fs::write(&tmp, text + "\n").is_ok() {
      let _ = fs::rename(&tmp, path);
    }
  }
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;

  /// Reads the progress file back as JSON, the way a render server reads it.
  fn read(path: &PathBuf) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
  }

  /// Takes a `Progress` through every phase (loading, rendering, writing, done) and checks the progress file
  /// after each step: no ETA before any pixel is done, `writing` writes out the count `add` held back, and
  /// `done` reports 100 percent with an ETA of zero.
  #[test]
  fn the_file_follows_the_phases() {
    let path = std::env::temp_dir().join(format!("raytracer-progress-{}", std::process::id()));
    let progress = Progress::new(Some(path.clone()), 1000, 4);
    assert_eq!(read(&path)["phase"], "loading");

    progress.rendering();
    assert_eq!(read(&path)["phase"], "rendering");
    assert_eq!(read(&path)["eta"], serde_json::Value::Null); // Nothing is done yet, so there is no ETA.

    progress.add(250);
    progress.writing(); // Writes out the count that add() hasn't written yet.
    let snap = read(&path);
    assert_eq!((snap["phase"].as_str(), snap["done"].as_u64(), snap["percent"].as_f64()), (Some("writing"), Some(250), Some(25.0)));
    assert_eq!(snap["threads"], 4);

    progress.add(750);
    progress.done();
    let snap = read(&path);
    assert_eq!((snap["phase"].as_str(), snap["percent"].as_f64(), snap["eta"].as_f64()), (Some("done"), Some(100.0), Some(0.0)));
    let _ = fs::remove_file(&path);
  }
}
