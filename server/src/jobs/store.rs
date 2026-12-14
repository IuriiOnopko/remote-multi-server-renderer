use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rocket::fairing::AdHoc;
use rocket::serde::json;

use crate::network_objects::server_packets::{Job, JobState, Progress};
use crate::receiver::config::ServerConfig;

// the jobs the hub sent, a folder each in jobs_dir:
//   data      what the hub sent, run_command reads it
//   job.json  the Job, so it survives a restart
//   output    what run_command wrote
//   log       what run_command printed
//   progress  how far run_command is, JSON
pub struct Store {
  dir: PathBuf, // absolute, run_command gets full paths
  pub jobs: BTreeMap<String, Entry>,
}

pub struct Entry {
  pub job: Job,
  pub child: Option<Child>, // run_command, while it runs
}

// managed state. a plain mutex, nothing waits while it's locked. Arc so the watcher can keep one
#[derive(Clone)]
pub struct Jobs(pub Arc<Mutex<Store>>);

pub fn now() -> u64 {
  SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Store {
  // every folder with a job.json is a job. one that was running when the server stopped has failed
  pub fn load(dir: &Path) -> Result<Store, String> {
    let at = |e: io::Error| format!("{}: {e}", dir.display());
    fs::create_dir_all(dir).map_err(at)?;
    let dir = fs::canonicalize(dir).map_err(at)?;

    let mut store = Store { dir, jobs: BTreeMap::new() };
    for folder in fs::read_dir(&store.dir).map_err(at)? {
      let path = folder.map_err(at)?.path().join("job.json");
      let Ok(text) = fs::read_to_string(&path) else { continue }; // not a job
      let mut job: Job = json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
      if job.state == JobState::Running {
        job.state = JobState::Failed;
        job.log = "the server stopped while it ran".into();
        store.save(&job).map_err(at)?;
      }
      store.jobs.insert(job.name.clone(), Entry { job, child: None });
    }
    Ok(store)
  }

  pub fn folder(&self, name: &str) -> PathBuf {
    self.dir.join(name)
  }

  // the job as it goes out: a running one gets its progress and log read fresh
  pub fn report(&self, name: &str) -> Option<Job> {
    let mut job = self.jobs.get(name)?.job.clone();
    if job.state == JobState::Running {
      job.progress = read_progress(&self.folder(name));
      job.log = tail(&self.folder(name).join("log"), LOG_LINES);
    }
    Some(job)
  }

  // data -> <job>/data, a new job or the old one replaced (its output and log go too)
  pub fn put(&mut self, name: &str, data: &str) -> io::Result<Job> {
    let folder = self.folder(name);
    fs::create_dir_all(&folder)?;
    fs::write(folder.join("data"), data)?;
    let _ = fs::remove_file(folder.join("output"));
    let _ = fs::remove_file(folder.join("log"));

    let job = Job {
      name: name.into(),
      state: JobState::Stored,
      bytes: data.len() as u64,
      stored: now(),
      started: None,
      finished: None,
      exit_code: None,
      output_bytes: None,
      progress: None,
      log: String::new(),
    };
    self.save(&job)?;
    self.jobs.insert(name.into(), Entry { job: job.clone(), child: None });
    Ok(job)
  }

  // <job>/job.json. write a copy, then rename it over, so a crash never leaves half a file
  // could try to catch it and recover, but shouldn't encounter it on a large enough task
  // regardless
  pub fn save(&self, job: &Job) -> io::Result<()> {
    let text = json::to_pretty_string(job).map_err(io::Error::other)?;
    let path = self.folder(&job.name).join("job.json");
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text + "\n")?;
    fs::rename(&tmp, &path)
  }

  // stops run_command if it runs, then forgets the job and deletes its folder
  pub fn remove(&mut self, name: &str) -> io::Result<Option<Job>> {
    let Some(mut entry) = self.jobs.remove(name) else { return Ok(None) };
    if let Some(mut child) = entry.child.take() {
      let _ = child.kill();
      let _ = child.wait();
    }
    fs::remove_dir_all(self.folder(name))?;
    Ok(Some(entry.job))
  }
}

// <job>/progress as run_command last wrote it, with percent worked out here, to 0.1.
// none if there's no file yet, or it isn't the JSON the ray tracer writes
pub fn read_progress(folder: &Path) -> Option<Progress> {
  let text = fs::read_to_string(folder.join("progress")).ok()?;
  let mut progress: Progress = json::from_str(&text).ok()?;
  if progress.total == 0 {
    return None;
  }
  let percent = progress.done.min(progress.total) as f64 * 100.0 / progress.total as f64;
  progress.percent = ((percent * 10.0).round() / 10.0) as f32;
  Some(progress)
}

// how much of the log a report carries
pub const LOG_LINES: usize = 20;

// last lines of a file
pub fn tail(path: &Path, lines: usize) -> String {
  let text = fs::read_to_string(path).unwrap_or_default();
  let all: Vec<&str> = text.lines().collect();
  all[all.len().saturating_sub(lines)..].join("\n")
}

// loads jobs_dir at launch, a broken job.json stops the launch instead of being written over
pub fn fairing() -> AdHoc {
  AdHoc::try_on_ignite("jobs", |rocket| async move {
    let Some(dir) = rocket.state::<ServerConfig>().map(|c| c.jobs_dir.clone()) else {
      return Err(rocket);
    };
    
    match Store::load(&dir) {
      Ok(store) => {
        info!("{} job(s) in {}", store.jobs.len(), store.dir.display());
        Ok(rocket.manage(Jobs(Arc::new(Mutex::new(store)))))
      }
      Err(e) => {
        error!("can't load the jobs: {e}");
        Err(rocket)
      }
    }
  })
}
