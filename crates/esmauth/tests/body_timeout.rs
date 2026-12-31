//! Port of `main_synctest_test.go`. It needs a fake clock, which is process-wide.
mod esmauth {
    use std::io::{self, Read};
    use std::time::Duration;

    use esm_http::Canceler;
    use esm_http::httpserver::{Body, ErrorWithStatusCode};
    use esm_runtime::clock::{self, FakeClock};
    use esmauth::esmauth::{BufferSizes, Context, buffer_request_body};

    /// Fails after a delay.
    struct TimeoutBody {
        delay: Duration,
    }

    impl Read for TimeoutBody {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            clock::sleep(self.delay);
            Err(io::ErrorKind::TimedOut.into())
        }
    }

    #[test]
    fn buffer_request_body_timeout() {
        let fake = FakeClock::install(946_684_800 * 1_000_000_000);
        let max_queue_duration = Duration::from_millis(100);
        let ctx = Context::new(Canceler::default(), max_queue_duration);
        let body = TimeoutBody { delay: max_queue_duration + Duration::from_millis(100) };
        let sizes = BufferSizes { buffer: 32 * 1024, max_to_retry: 16 * 1024 };
        let err = std::thread::scope(|s| {
            let reader =
                s.spawn(|| buffer_request_body(&ctx, Body::Boxed(Box::new(body)), sizes, "foo").err().unwrap());
            while !reader.is_finished() {
                fake.advance(Duration::from_millis(50));
                std::thread::sleep(Duration::from_millis(5));
            }
            reader.join().unwrap()
        });
        let err = err.downcast_ref::<ErrorWithStatusCode>().unwrap_or_else(|| panic!("unexpected error type: {err:#}"));
        assert_eq!(err.status_code, 408);
        assert_eq!(
            err.err.to_string(),
            "reject request from the user foo because the request body couldn't be read in -maxQueueDuration=100ms; read 0 bytes in 0s"
        );
    }
}
