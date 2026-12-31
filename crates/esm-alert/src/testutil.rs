//! Helpers shared by the tests.
use std::sync::atomic::{AtomicUsize, Ordering};

use esm_http::httpserver::{self, Request, ResponseWriter, ServeOptions};
use parking_lot::{Mutex, MutexGuard};

/// Serialises the tests which change flags or other global state.
pub fn lock_globals() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock()
}

/// An HTTP server, like Go's `httptest.Server`. It stops on drop.
pub struct TestServer {
    addr: String,
    pub url: String,
}

impl TestServer {
    /// A panic of the handler closes the connection.
    pub fn new(handler: impl Fn(&mut ResponseWriter, &mut Request) + Send + Sync + 'static) -> TestServer {
        static COUNT: AtomicUsize = AtomicUsize::new(1);
        // The servers are registered by address, so each one needs another spelling of the port 0.
        let addr = format!("127.0.0.1:{}", "0".repeat(COUNT.fetch_add(1, Ordering::Relaxed)));
        let handler = httpserver::handler(move |w, r| {
            handler(w, r);
            true
        });
        let options = ServeOptions { disable_builtin_routes: true, ..ServeOptions::default() };
        httpserver::serve(std::slice::from_ref(&addr), handler, options);
        let url = format!("http://{}", httpserver::local_addr(&addr).unwrap());
        TestServer { addr, url }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = httpserver::stop(std::slice::from_ref(&self.addr));
    }
}

/// Asserts that the error contains `want`.
#[track_caller]
pub fn expect_error<T>(result: anyhow::Result<T>, want: &str) {
    let Err(err) = result else { panic!("expected the error {want:?}") };
    let err = format!("{err:#}");
    assert!(err.contains(want), "expected {want:?} in {err:?}");
}
