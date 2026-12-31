//! `-loggerMaxArgLen` shortens long arguments, never the constant text of a message.
//! It is a separate binary, since it configures the process-wide logger through its flags.
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use esm_runtime::{errorf, logger, throttled_errorf};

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
fn keeps_constant_text() {
    esm_runtime::envflag::parse_flags(["-loggerMaxArgLen=10".to_owned()]).unwrap();
    logger::init_no_log_flags();
    let output = Output::default();
    logger::set_output_for_tests(Box::new(output.clone()));
    let take = || {
        let out = String::from_utf8(std::mem::take(&mut *output.0.lock().unwrap())).unwrap();
        out.trim_end().rsplit('\t').next().unwrap().to_owned()
    };

    let (short, long) = ("ab".to_owned(), "0123456789abcdef".to_owned());
    errorf!("cannot open the configuration file {} because it is missing", short);
    assert_eq!(take(), "cannot open the configuration file ab because it is missing");
    errorf!("cannot open the configuration file {long} because it is missing");
    assert_eq!(take(), "cannot open the configuration file 0123..cdef because it is missing");
    errorf!("braces {{are constant text}}: {:?}", long);
    assert_eq!(take(), "braces {are constant text}: \"0123..cdef\"");

    let lt = logger::with_throttler("keeps_constant_text", Duration::from_secs(3600));
    throttled_errorf!(lt, "cannot open the configuration file {long}");
    assert_eq!(
        take(),
        "cannot open the configuration file 0123..cdef. (Similar 0 log messages were dropped due to throttling)"
    );
}
