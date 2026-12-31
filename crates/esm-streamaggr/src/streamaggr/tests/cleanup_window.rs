// Generated from Go's tests by a script; the rows are unchanged.
use std::time::Duration;

use super::MIN_LABELS_CLEANUP_WINDOW;

pub fn cases(f: &mut dyn FnMut(Duration, &str, bool)) {
    // the cleanup is disabled
    f(
        Duration::ZERO,
        r#"
- interval: 1h
  outputs: [total]
"#,
        true,
    );

    // the window is smaller than MIN_LABELS_CLEANUP_WINDOW
    f(
        MIN_LABELS_CLEANUP_WINDOW - Duration::from_secs(1),
        r#"
- interval: 1m
  outputs: [total]
"#,
        false,
    );

    f(
        MIN_LABELS_CLEANUP_WINDOW,
        r#"
- interval: 1m
  outputs: [total]
"#,
        true,
    );

    f(
        MIN_LABELS_CLEANUP_WINDOW,
        r#"
- interval: 1m
  staleness_interval: 7m
  outputs: [total]
"#,
        true,
    );

    f(
        MIN_LABELS_CLEANUP_WINDOW,
        r#"
- interval: 1m
  staleness_interval: 8m
  outputs: [total]
"#,
        false,
    );

    f(
        MIN_LABELS_CLEANUP_WINDOW,
        r#"
- interval: 1m
  outputs: [total]
- interval: 3m
  outputs: [total]
"#,
        false,
    );
}
