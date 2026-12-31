//! The threads of `client.go` which pass blocks from the queue to the remote storage.
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use esm_http::url::Url;
use esm_runtime::gofmt::Quoted;
use esm_runtime::{fatalf, infof};
use parking_lot::Mutex;

use super::client::Client;
use crate::persistentqueue::FastQueue;

/// How long the requests in progress may take after the stop.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Appends the next block to the buffer. Returns false if the queue is stopped.
type ReadBlock = fn(&FastQueue, &mut Vec<u8>) -> bool;

/// What a worker is doing.
enum Activity {
    /// Waiting for a block, or finishing.
    Idle,
    /// Sending this block.
    Sending(Arc<[u8]>),
    /// Sending the blocks left in memory after the stop. This has its own time limit.
    Draining,
    /// The block was returned to the queue, since sending took too long after the stop. The worker
    /// mustn't use the queue any more.
    Abandoned,
}

struct Shared {
    client: Client,
    fq: Arc<FastQueue>,
    /// Set right before `stop` is disconnected.
    stop_deadline: OnceLock<Instant>,
    stop: Receiver<()>,
}

struct Worker {
    activity: Arc<Mutex<Activity>>,
    /// Disconnected when the thread finishes.
    done: Receiver<()>,
}

/// The workers of one `-remoteWrite.url`.
pub(super) struct Workers {
    shared: Arc<Shared>,
    workers: Vec<Worker>,
    /// Dropping it stops the client and the workers.
    stop: Mutex<Option<Sender<()>>>,
    sanitized_url: String,
}

impl Shared {
    fn is_stopped(&self) -> bool {
        self.stop.try_recv() == Err(TryRecvError::Disconnected)
    }

    fn run_worker(&self, read_block: ReadBlock, activity: &Mutex<Activity>) {
        let mut buf = Vec::new();
        loop {
            buf.clear();
            if !read_block(&self.fq, &mut buf) {
                return;
            }
            let block: Arc<[u8]> = buf.as_slice().into();
            *activity.lock() = Activity::Sending(Arc::clone(&block));
            let ok = self.client.send_block(&block);
            {
                let mut activity = activity.lock();
                if matches!(*activity, Activity::Abandoned) {
                    return;
                }
                if !ok {
                    // Return the unsent block to the queue.
                    self.fq.must_write_block_ignore_disabled_pq(&block);
                }
                let is_stopped = self.is_stopped();
                *activity = if ok && is_stopped { Activity::Draining } else { Activity::Idle };
                if ok && !is_stopped {
                    continue;
                }
            }
            if ok {
                self.drain_inmemory_queue(&mut buf);
            }
            return;
        }
    }

    fn drain_inmemory_queue(&self, buf: &mut Vec<u8>) {
        while self.stop_deadline.get().is_none_or(|deadline| Instant::now() < *deadline) {
            buf.clear();
            if !self.fq.must_read_inmemory_block(buf) {
                // The queue is empty, or the rest of it is on disk.
                return;
            }
            // Failed requests aren't repeated after the stop.
            if !self.client.send_block(&buf.as_slice().into()) {
                self.fq.must_write_block_ignore_disabled_pq(buf);
                return;
            }
        }
    }
}

/// The number of threads for an `-remoteWrite.url`.
#[derive(Clone, Copy)]
pub(super) struct WorkersCount {
    pub regular: usize,
    /// The workers which read only the blocks in memory.
    pub inmemory: usize,
}

impl Workers {
    pub fn start(
        idx: usize,
        url: &Url,
        sanitized_url: &str,
        fq: &Arc<FastQueue>,
        concurrency: usize,
        count: WorkersCount,
    ) -> Self {
        let (stop_tx, stop) = crossbeam_channel::bounded(0);
        let client = Client::new(idx, url, sanitized_url, concurrency, stop.clone());
        let shared = Arc::new(Shared { client, fq: Arc::clone(fq), stop_deadline: OnceLock::new(), stop });
        let spawn = |read_block: ReadBlock| {
            let activity = Arc::new(Mutex::new(Activity::Idle));
            let (done_tx, done) = crossbeam_channel::bounded::<()>(0);
            let (shared, worker_activity) = (Arc::clone(&shared), Arc::clone(&activity));
            let thread = std::thread::Builder::new().name("rw-worker".to_owned()).spawn(move || {
                let _done = done_tx;
                shared.run_worker(read_block, &worker_activity);
            });
            if let Err(e) = thread {
                fatalf!("cannot start a worker for -remoteWrite.url={}: {}", Quoted(sanitized_url), e);
            }
            Worker { activity, done }
        };
        let inmemory = (0..count.inmemory).map(|_| spawn(FastQueue::must_read_inmemory_block_blocking));
        let regular = (0..count.regular).map(|_| spawn(FastQueue::must_read_block));
        let workers = inmemory.chain(regular).collect();
        infof!("initialized client for -remoteWrite.url={}", Quoted(sanitized_url));
        Self { shared, workers, stop: Mutex::new(Some(stop_tx)), sanitized_url: sanitized_url.to_owned() }
    }

    pub fn client(&self) -> &Client {
        &self.shared.client
    }

    /// Stops the workers. The blocks which couldn't be sent are returned to the queue. The readers of
    /// the queue must be unblocked before the call.
    pub fn must_stop(&self) {
        let Some(stop) = self.stop.lock().take() else { return };
        let deadline = *self.shared.stop_deadline.get_or_init(|| Instant::now() + STOP_TIMEOUT);
        drop(stop);
        for worker in &self.workers {
            worker.must_stop(deadline, &self.shared.fq);
        }
        infof!("stopped client for -remoteWrite.url={}", Quoted(&self.sanitized_url));
    }
}

impl Worker {
    fn must_stop(&self, deadline: Instant, fq: &FastQueue) {
        const RECHECK_INTERVAL: Duration = Duration::from_millis(100);
        let mut timeout = deadline.saturating_duration_since(Instant::now());
        while self.done.recv_timeout(timeout) == Err(RecvTimeoutError::Timeout) {
            timeout = RECHECK_INTERVAL;
            let mut activity = self.activity.lock();
            if let Activity::Sending(block) = &*activity {
                fq.must_write_block_ignore_disabled_pq(block);
                *activity = Activity::Abandoned;
                return;
            }
        }
    }
}
