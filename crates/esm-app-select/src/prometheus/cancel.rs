//! Canceling queries whose clients are gone, as the request context does in Go.
use std::collections::HashMap;
use std::sync::LazyLock;
use std::thread;
use std::time::Duration;

use esm_http::httpserver::Request;
use esm_promql::searchutil::Deadline;
use esm_runtime::errorf;
use parking_lot::{Condvar, Mutex};

/// How often the clients are checked.
const CHECK_INTERVAL: Duration = Duration::from_millis(50);
/// The watcher parks after this number of checks without requests. This way it isn't woken up
/// by every request under load.
const MAX_IDLE_CHECKS: u32 = 100;

/// The requests being executed, which are lent to the watcher thread.
#[derive(Default)]
struct Watcher {
    state: Mutex<State>,
    wake_up: Condvar,
}

#[derive(Default)]
struct State {
    requests: HashMap<u64, (Request, Deadline)>,
    next_id: u64,
    is_started: bool,
    is_parked: bool,
}

static WATCHER: LazyLock<Watcher> = LazyLock::new(Watcher::default);

impl Watcher {
    fn run(&self) {
        let mut idle_checks = 0;
        loop {
            {
                let mut state = self.state.lock();
                for (r, deadline) in state.requests.values() {
                    if r.is_canceled() {
                        deadline.cancel();
                    }
                }
                idle_checks = if state.requests.is_empty() { idle_checks + 1 } else { 0 };
                if idle_checks > MAX_IDLE_CHECKS {
                    state.is_parked = true;
                    self.wake_up.wait_while(&mut state, |state| state.requests.is_empty());
                    state.is_parked = false;
                    idle_checks = 0;
                }
            }
            thread::sleep(CHECK_INTERVAL);
        }
    }

    fn add(&'static self, r: Request, deadline: Deadline) -> u64 {
        let mut state = self.state.lock();
        state.next_id += 1;
        let id = state.next_id;
        state.requests.insert(id, (r, deadline));
        if !state.is_started {
            match thread::Builder::new().name("cancel-watcher".to_owned()).spawn(move || self.run()) {
                Ok(_) => state.is_started = true,
                // The deadline still limits the query. The next request tries again.
                Err(e) => errorf!("cannot start the thread watching for canceled requests: {}", e),
            }
        }
        if state.is_parked {
            self.wake_up.notify_one();
        }
        id
    }
}

/// Runs `f`, canceling `deadline` if the client of `r` disconnects or the server shuts down.
pub fn with_cancel<T>(r: &mut Request, deadline: &Deadline, f: impl FnOnce() -> T) -> T {
    // A request can be sent to another thread, but it cannot be shared with it.
    let Ok(placeholder) = Request::new("GET", "/") else { return f() };
    let id = WATCHER.add(std::mem::replace(r, placeholder), deadline.clone());
    let result = f();
    if let Some((lent, _)) = WATCHER.state.lock().requests.remove(&id) {
        *r = lent;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returns_the_request() {
        let mut r = Request::new("GET", "/foo?a=b").unwrap();
        let deadline = Deadline::default();
        assert_eq!(with_cancel(&mut r, &deadline, || 42), 42);
        assert_eq!(r.path(), "/foo");
        assert_eq!(r.form_value("a"), "b");
        assert!(!deadline.is_done());
    }
}
