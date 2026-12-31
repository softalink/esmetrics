//! The server's own messages go through `logger.StdErrorLogger`, at the error level.
use std::io;
use std::sync::{Arc, Mutex};

use super::log_tls_error;

#[derive(Clone, Default)]
struct Output(Arc<Mutex<Vec<u8>>>);

impl io::Write for Output {
    fn write(&mut self, p: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(p);
        Ok(p.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn tls_handshake_errors_are_logged_as_errors() {
    let output = Output::default();
    esm_runtime::logger::set_output_for_tests(Box::new(output.clone()));
    let err = io::Error::new(io::ErrorKind::InvalidData, rustls::Error::General("boom".to_owned()));
    log_tls_error("10.1.2.3:4", &err);
    esm_runtime::logger::reset_output_for_tests();
    let text = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
    let line = text.lines().find(|l| l.contains("TLS handshake error from 10.1.2.3:4")).unwrap();
    assert!(line.contains("\terror\t"), "{line}");
}
