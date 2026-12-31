//! Log lines carry the level and the caller location Go gives them.
use std::io::Write;
use std::sync::{Arc, Mutex};

use esm_http::httpserver::ResponseWriter;
use esm_runtime::logger;

#[derive(Clone, Default)]
struct Output(Arc<Mutex<Vec<u8>>>);

impl Write for Output {
    fn write(&mut self, p: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(p);
        Ok(p.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Output {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

#[test]
fn log_lines_name_the_caller_and_go_level() {
    let output = Output::default();
    logger::set_output_for_tests(Box::new(output.clone()));

    // `WarnfSkipframes(1, ..)`: the line is the caller's, not the response writer's.
    let mut w = ResponseWriter::recorder();
    w.write_header(200);
    w.write_header(500);
    let text = output.text();
    assert!(text.contains("\twarn\tcrates/esm-http/tests/logger_sites.rs:") && text.contains("already sent"), "{text}");

    // `logger.StdErrorLogger()` logs errors at the caller.
    logger::std_error_logger().print("from the standard logger");
    logger::reset_output_for_tests();
    let text = output.text();
    let line = text.lines().find(|l| l.contains("from the standard logger")).unwrap();
    assert!(line.contains("\terror\tcrates/esm-http/tests/logger_sites.rs:"), "{line}");
}
