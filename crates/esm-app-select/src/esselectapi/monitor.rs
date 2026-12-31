//! Canceling requests whose clients close the connection or send the cancel marker.
//!
//! Go starts a goroutine per request, which reads from the connection meanwhile. Starting an OS thread takes longer than a small
//! request, so a single thread looks at the connections of all the running requests from time to time.
use std::io;
use std::sync::{Arc, LazyLock};
use std::thread;
use std::time::Duration;

use esm_http::handshake::{BufferedConn, CANCEL_REQUEST_MARKER, Conn};
use esm_runtime::{errorf, warnf};
use parking_lot::{Condvar, Mutex};

use super::Context;
use super::conn::ServerConn;

/// How often the connections are checked.
const CHECK_INTERVAL: Duration = Duration::from_millis(10);
/// The watcher parks after this number of checks without requests. This way it isn't woken up by every request under load.
const MAX_IDLE_CHECKS: u32 = 100;

/// A running request.
struct Request {
    conn: Arc<ServerConn>,
    bc: Arc<BufferedConn>,
    ctx: Context,
    /// What the client has sent since the start of the request. The marker comes with its size.
    received: [u8; CANCEL_REQUEST_MARKER.len() + 8],
    len: usize,
}

/// `None` if the request has ended or was canceled. The lock is held while the watcher reads from the connection.
type Entry = Arc<Mutex<Option<Request>>>;

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    is_started: bool,
    is_parked: bool,
}

#[derive(Default)]
struct Watcher {
    state: Mutex<State>,
    wake_up: Condvar,
}

static WATCHER: LazyLock<Watcher> = LazyLock::new(Watcher::default);

/// Cancels the context of a request until it is dropped.
pub(super) struct Monitor(Entry);

impl Monitor {
    /// Nothing else may read from the connection while the result exists.
    pub(super) fn start(conn: &Arc<ServerConn>, bc: &Arc<BufferedConn>, ctx: Context) -> Self {
        conn.set_nonblocking_reads(true);
        let request = Request {
            conn: Arc::clone(conn),
            bc: Arc::clone(bc),
            ctx,
            received: [0; CANCEL_REQUEST_MARKER.len() + 8],
            len: 0,
        };
        let entry = Arc::new(Mutex::new(Some(request)));
        WATCHER.add(Arc::clone(&entry));
        Self(entry)
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        // After this the watcher doesn't use the connection.
        let request = self.0.lock().take();
        if let Some(request) = request {
            request.conn.set_nonblocking_reads(false);
        }
        WATCHER.state.lock().entries.retain(|e| !Arc::ptr_eq(e, &self.0));
    }
}

impl Watcher {
    fn add(&'static self, entry: Entry) {
        let mut state = self.state.lock();
        state.entries.push(entry);
        if !state.is_started {
            match thread::Builder::new().name("vmselect-monitor".to_owned()).spawn(move || self.run()) {
                Ok(_) => state.is_started = true,
                // The next request tries again.
                Err(e) => errorf!("connMonitor: cannot start a thread: {}", e),
            }
        }
        if state.is_parked {
            self.wake_up.notify_one();
        }
    }

    fn run(&self) {
        let mut entries = Vec::new();
        let mut idle_checks = 0;
        loop {
            thread::sleep(CHECK_INTERVAL);
            {
                let mut state = self.state.lock();
                idle_checks = if state.entries.is_empty() { idle_checks + 1 } else { 0 };
                if idle_checks > MAX_IDLE_CHECKS {
                    state.is_parked = true;
                    self.wake_up.wait_while(&mut state, |state| state.entries.is_empty());
                    state.is_parked = false;
                    idle_checks = 0;
                }
                entries.extend(state.entries.iter().cloned());
            }
            for entry in entries.drain(..) {
                let mut request = entry.lock();
                if let Some(r) = request.as_mut()
                    && r.must_cancel()
                    && let Some(r) = request.take()
                {
                    r.conn.set_nonblocking_reads(false);
                    r.ctx.cancel();
                }
            }
        }
    }
}

impl Request {
    /// Reads what the client has sent, without waiting for it.
    fn must_cancel(&mut self) -> bool {
        while self.len < self.received.len() {
            let err = match self.bc.read(&mut self.received[self.len..]) {
                // The client has closed the connection.
                Ok(0) if self.len == 0 => return true,
                Ok(0) => io::Error::new(io::ErrorKind::UnexpectedEof, "unexpected EOF"),
                Ok(n) => {
                    self.len += n;
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::TimedOut => return false,
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof && self.len == 0 => return true,
                Err(e) => e,
            };
            errorf!("connMonitor: unexpected Read error for the connection {:?}: {}", self.bc.remote_addr(), err);
            break;
        }
        if self.len != self.received.len() || self.received[8..] != *CANCEL_REQUEST_MARKER.as_bytes() {
            warnf!(
                "connMonitor: unexpected non-empty read={:?} from remote addr: {}",
                String::from_utf8_lossy(&self.received[..self.len]),
                self.bc.remote_addr()
            );
        }
        true
    }
}
