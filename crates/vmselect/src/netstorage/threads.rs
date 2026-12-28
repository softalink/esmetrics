//! The threads which talk to the storage nodes. They outlive their requests, since a request doesn't wait for slow nodes if it doesn't
//! need them.
use std::io;
use std::sync::LazyLock;
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};

type Job = Box<dyn FnOnce() + Send>;

/// How long a thread waits for the next job.
const MAX_IDLE_DURATION: Duration = Duration::from_secs(10);

/// Passes jobs to the idle threads. There is no queue: a job is sent only if a thread waits for it.
static IDLE_THREADS: LazyLock<(Sender<Job>, Receiver<Job>)> = LazyLock::new(|| crossbeam_channel::bounded(0));

/// Runs `job` on an idle thread, or on a new one. It never waits for the running jobs.
pub(super) fn spawn(job: impl FnOnce() + Send + 'static) -> io::Result<()> {
    let (idle_tx, idle_rx) = &*IDLE_THREADS;
    let Err(job) = idle_tx.try_send(Box::new(job)) else { return Ok(()) };
    let job = job.into_inner();
    let run = move || {
        job();
        while let Ok(job) = idle_rx.recv_timeout(MAX_IDLE_DURATION) {
            job();
        }
    };
    thread::Builder::new().name("vmselect-rpc".to_owned()).spawn(run).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_all_jobs_at_once() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(20));
        for round in 0..3 {
            for i in 0..20 {
                let (tx, barrier) = (tx.clone(), barrier.clone());
                spawn(move || {
                    barrier.wait();
                    tx.send(i).unwrap();
                })
                .unwrap();
            }
            let mut got: Vec<i32> = (0..20).map(|_| rx.recv_timeout(Duration::from_secs(60)).unwrap()).collect();
            got.sort_unstable();
            assert_eq!(got, (0..20).collect::<Vec<_>>(), "round {round}");
        }
    }
}
