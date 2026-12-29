//! Run a list of independent jobs on scoped threads.
use std::sync::{Mutex, PoisonError};

/// More threads than this are not used.
pub(crate) const MAX_THREADS: usize = 64;

/// Run every job once, on the calling thread and up to `threads - 1` more.
/// Each thread makes one `state` and reuses it for all of its jobs.
pub(crate) fn run<J: Send, S>(
    threads: usize,
    jobs: Vec<J>,
    state: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, J) + Sync,
) {
    let threads = threads.min(jobs.len()).min(MAX_THREADS);
    if threads <= 1 {
        let mut state = state();
        for job in jobs {
            work(&mut state, job);
        }
        return;
    }
    let queue = Mutex::new(jobs.into_iter());
    let drain = || {
        let mut state = state();
        loop {
            let job = queue.lock().unwrap_or_else(PoisonError::into_inner).next();
            let Some(job) = job else { break };
            work(&mut state, job);
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..threads {
            // Without another thread the others do its share.
            let _ = std::thread::Builder::new().spawn_scoped(scope, drain);
        }
        drain();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_job_runs_once() {
        for threads in [0, 1, 3, 200] {
            let mut done = vec![0_u32; 100];
            run(threads, done.iter_mut().collect(), || (), |(), n| *n += 1);
            assert_eq!(done, [1; 100]);
        }
    }
}
