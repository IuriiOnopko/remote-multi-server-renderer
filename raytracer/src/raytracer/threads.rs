use std::sync::Mutex;
use std::thread;

// INVLD splits a render's rows between threads, used by render::render and viewer::trace
// from stage 2. trace.rs renders a task's pixels with it, in chunks instead of rows

// cores left for the OS and the viewer's window
const SPARE_CORES: usize = 2;

// logical cores, use 1 if the OS can't tell
pub fn core_count() -> usize {
  thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
}

// cores - SPARE_CORES, rounded down to even, at least 2 (8 cores on an M1 -> 6 threads)
pub fn threads_for(cores: usize) -> usize {
  let free = cores.saturating_sub(SPARE_CORES);
  (free - free % 2).max(2)
}

pub fn thread_count() -> usize {
  threads_for(core_count())
}

// calls shade_row(index, row) for every row on thread_count() threads. each thread takes the next
// row nobody has taken yet, so slower cores or cheaper rows don't leave the others waiting
#[allow(dead_code)] // nothing calls it, trace.rs picks its own thread count (for_each_row_on)
pub fn for_each_row<R: Send>(rows: impl Iterator<Item = R> + Send, shade_row: impl Fn(usize, R) + Sync) {
  for_each_row_on(thread_count(), rows, shade_row);
}

// for_each_row on a given number of threads (a render server uses all of its cores)
pub fn for_each_row_on<R: Send>(threads: usize, rows: impl Iterator<Item = R> + Send, shade_row: impl Fn(usize, R) + Sync) {
  // lock is only held while taking a row, not while shading it
  let rows = Mutex::new(rows.enumerate());
  // scoped threads can borrow the camera and scene, since the scope waits for all of them to finish
  thread::scope(|s| {
    for _ in 0..threads.max(1) {
      s.spawn(|| loop {
        let next = rows.lock().unwrap().next(); // lock, take one row, unlock
        match next {
          Some((i, row)) => shade_row(i, row), // shade it, no lock held
          None => break,  // queue empty -> this thread is done
        }
      });
    }
  });
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn spare_cores_are_left_free_and_the_count_rounded_down_to_even() {
    assert_eq!(threads_for(8), 6);   // M1
    assert_eq!(threads_for(9), 6);   // 7 left -> 6
    assert_eq!(threads_for(10), 8);
    assert_eq!(threads_for(16), 14);
  }

  #[test]
  fn small_systems_still_get_two_threads() {
    for cores in 0..=4 {
      assert_eq!(threads_for(cores), 2, "{cores} cores");
    }
  }

  #[test]
  fn the_thread_count_is_always_even() {
    for cores in 0..=128 {
      let n = threads_for(cores);
      assert!(n % 2 == 0 && n >= 2, "{cores} cores gave {n} threads");
      assert!(n <= cores.max(2), "{cores} cores gave {n} threads");
    }
    assert_eq!(thread_count() % 2, 0);
  }

  #[test]
  fn every_row_is_shaded_once_with_its_own_index() {
    // each row writes its index and counts its visits
    let (w, h) = (7, 50);
    let mut buffer = vec![usize::MAX; w * h];
    let mut visits = vec![0; h];
    let rows = buffer.chunks_mut(w).zip(visits.chunks_mut(1));
    for_each_row(rows, |y, (row, visit)| {
      row.fill(y);
      visit[0] += 1;
    });

    assert!(visits.iter().all(|&v| v == 1), "visits: {visits:?}");
    for (y, row) in buffer.chunks(w).enumerate() {
      assert!(row.iter().all(|&v| v == y), "row {y}: {row:?}");
    }
  }

  #[test]
  fn fewer_rows_than_threads_and_no_rows_are_fine() {
    let mut one = vec![0; 3];
    for_each_row(one.chunks_mut(3), |_, row| row.fill(1));
    assert_eq!(one, [1, 1, 1]);

    let mut none: Vec<u8> = Vec::new();
    for_each_row(none.chunks_mut(4), |_, _| panic!("there are no rows"));
  }

  #[test]
  fn any_thread_count_shades_every_row_once() {
    for threads in [0, 1, 3, 16] {
      let mut buffer = vec![0u32; 40];
      for_each_row_on(threads, buffer.chunks_mut(4), |i, row| row.iter_mut().for_each(|v| *v += i as u32 + 1));
      for (i, row) in buffer.chunks(4).enumerate() {
        assert!(row.iter().all(|&v| v == i as u32 + 1), "{threads} threads, row {i}: {row:?}");
      }
    }
  }
}
