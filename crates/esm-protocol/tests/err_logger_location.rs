//! `stdErrLogger` is `logger.ErrorfSkipframes(1, ..)`: the log line names the place in the parser
//! which rejected the input.
use std::collections::BTreeSet;
use std::io::Write;
use std::sync::{Arc, Mutex};

use esm_protocol::protoparser::prometheus::Rows;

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

#[test]
fn default_error_logger_names_the_call_site() {
    let output = Output::default();
    esm_runtime::logger::set_output_for_tests(Box::new(output.clone()));
    let mut scratch = Vec::new();
    let mut metadata = Vec::new();
    let mut rows = Rows::default();
    rows.unmarshal_with_metadata(&mut metadata, b"bad\n# TYPE m nope\n# TYPE x", &mut scratch, None);
    esm_runtime::logger::reset_output_for_tests();
    let text = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
    let locations: BTreeSet<&str> = text.lines().filter_map(|l| l.split('\t').nth(2)).collect();
    assert_eq!(locations.len(), 3, "{text}");
}
