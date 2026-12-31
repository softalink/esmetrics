//! `app/vmalert/config/log`: a logger which can be silenced.
use std::fmt::Arguments;
use std::sync::atomic::{AtomicBool, Ordering};

use esm_runtime::{errorf, infof, warnf};

#[derive(Default)]
pub struct Logger {
    is_disabled: AtomicBool,
}

impl Logger {
    pub const fn new() -> Self {
        Self { is_disabled: AtomicBool::new(false) }
    }

    /// Ignores all the messages while `v` is set.
    pub fn suppress(&self, v: bool) {
        self.is_disabled.store(v, Ordering::Release);
    }

    fn is_disabled(&self) -> bool {
        self.is_disabled.load(Ordering::Acquire)
    }

    pub fn errorf(&self, args: Arguments) {
        if !self.is_disabled() {
            errorf!("{}", args);
        }
    }

    pub fn warnf(&self, args: Arguments) {
        if !self.is_disabled() {
            warnf!("{}", args);
        }
    }

    pub fn infof(&self, args: Arguments) {
        if !self.is_disabled() {
            infof!("{}", args);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::Arc;

    use esm_runtime::logger;
    use parking_lot::Mutex;

    use super::*;

    #[derive(Clone, Default)]
    struct Output(Arc<Mutex<Vec<u8>>>);

    impl Write for Output {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend_from_slice(b);
            Ok(b.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn output() {
        let output = Output::default();
        logger::set_output_for_tests(Box::new(output.clone()));
        let must_match = |want: &str, is_expected: bool| {
            // Other tests may log at the same time.
            let got = String::from_utf8(std::mem::take(&mut *output.0.lock())).unwrap();
            assert_eq!(got.contains(want), is_expected, "{got}");
        };
        let log = Logger::default();

        log.warnf(format_args!("foo-to-find"));
        must_match("foo-to-find", true);

        log.infof(format_args!("info {}", 2));
        must_match("info 2", true);

        log.errorf(format_args!("error {} {}", "baz", 5));
        must_match("error baz 5", true);

        log.suppress(true);

        log.warnf(format_args!("foo-to-find"));
        must_match("foo-to-find", false);

        log.infof(format_args!("info {}", 2));
        must_match("info 2", false);

        log.errorf(format_args!("error {:?} {}", "baz", 5));
        must_match("error \"baz\" 5", false);
        logger::reset_output_for_tests();
    }
}
