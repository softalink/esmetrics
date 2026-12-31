//! Durations don't follow steps of the wall clock, as with Go's `time.Since`.
//!
//! These tests install the process-wide fake clock.
use std::time::Duration;

use esm_runtime::{clock, metrics, querytracer::Tracer};

#[test]
fn durations_ignore_wall_clock_steps() {
    let fake = clock::FakeClock::install(1_000_000_000_000);
    let set = metrics::Set::default();
    let histogram = set.get_or_create_histogram("h");
    let summary = set.get_or_create_summary("s");
    let tracer = Tracer::new(true, format_args!("root"));

    let start = clock::monotonic_nanos();
    fake.step_wall(3_600_000_000_000);
    fake.advance(Duration::from_millis(2500));
    histogram.update_duration(start);
    summary.update_duration(start);
    tracer.done();

    let mut out = String::new();
    set.write_prometheus(&mut out);
    assert!(out.contains("h_sum 2.5\n"), "{out}");
    assert!(out.contains("s_sum 2.5\n"), "{out}");
    let json = tracer.to_json();
    assert!(json.contains("\"duration_msec\":2500"), "{json}");
}
