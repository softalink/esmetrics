//! Go's `synctest` handshake tests, on the fake clock.
mod handshake {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use anyhow::{Result, anyhow};
    use esm_http::handshake::*;
    use esm_runtime::clock::FakeClock;

    type Server = fn(Arc<dyn Conn>) -> Result<()>;

    fn current(c: Arc<dyn Conn>) -> Result<()> {
        esinsert_server(c, 0).map(drop)
    }

    fn legacy(c: Arc<dyn Conn>) -> Result<()> {
        vminsert_server_with_legacy_hello(c, 0).map(drop)
    }

    /// Withholds the hello response until the client closes the timed out connection.
    fn stalled(c: Arc<dyn Conn>) -> Result<()> {
        read_message(&*c, VMINSERT_HELLO)?;
        let mut buf = [0; 64];
        while c.read(&mut buf)? > 0 {}
        Ok(())
    }

    /// Pairs each connection attempt with the next server function.
    struct Dialer {
        servers: std::vec::IntoIter<Server>,
        threads: Vec<JoinHandle<Result<()>>>,
    }

    impl Dialer {
        fn new(servers: Vec<Server>) -> Self {
            Dialer { servers: servers.into_iter(), threads: Vec::new() }
        }

        fn dial(&mut self) -> Result<Arc<dyn Conn>> {
            let server = self.servers.next().ok_or_else(|| anyhow!("unexpected connection attempt"))?;
            let (c, s) = pipe();
            let s: Arc<dyn Conn> = Arc::new(s);
            self.threads.push(std::thread::spawn(move || {
                let result = server(Arc::clone(&s));
                if result.is_err() {
                    s.close();
                }
                result
            }));
            Ok(Arc::new(c))
        }
    }

    #[test]
    fn vminsert_client_with_dialer() {
        let _clock = FakeClock::install(1_000_000_000);
        let f = |server: Server, want_legacy: bool| {
            let mut dialer = Dialer::new(vec![server, server]);
            let bc = esm_http::handshake::vminsert_client_with_dialer(|| dialer.dial(), 0)
                .expect("error on client handshake");
            assert_eq!(bc.is_legacy, want_legacy);
            let mut results = dialer.threads.drain(..).map(|t| t.join().unwrap());
            if want_legacy {
                assert!(results.next().unwrap().is_err(), "expected legacy server to reject the new protocol");
            }
            results.next().unwrap().expect("error on server handshake");
        };
        // server with only current protocol
        f(current, false);
        // server with only legacy protocol
        f(legacy, true);
    }

    #[test]
    fn vminsert_client_with_dialer_timeout() {
        let clock = FakeClock::install(1_000_000_000);
        let done = AtomicBool::new(false);
        let mut dialer = Dialer::new(vec![stalled as Server, current]);
        std::thread::scope(|s| {
            // The handshake times out only when the fake time passes.
            s.spawn(|| {
                while !done.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(50));
                    clock.advance(Duration::from_secs(1));
                }
            });
            let err = esm_http::handshake::vminsert_client_with_dialer(|| dialer.dial(), 0).err().unwrap();
            done.store(true, Ordering::Release);
            assert!(is_timeout_network_error(&err), "want network timeout; got {err:#}");
        });
        dialer.threads.remove(0).join().unwrap().expect("error on stalled server");

        let bc = esm_http::handshake::vminsert_client_with_dialer(|| dialer.dial(), 0)
            .expect("error on client handshake after retry");
        assert!(!bc.is_legacy, "unexpected legacy mode after retry");
        dialer.threads.remove(0).join().unwrap().expect("error on server handshake after retry");
    }
}
