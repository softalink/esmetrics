//! `vm_app_start_timestamp` is the time the process started, not the first scrape.
use std::time::Duration;

#[test]
fn start_time_is_taken_at_process_start() {
    std::thread::sleep(Duration::from_millis(1100));
    let mut out = String::new();
    esm_runtime::appmetrics::write_prometheus_metrics(&mut out);
    let uptime = out.lines().find_map(|l| l.strip_prefix("vm_app_uptime_seconds ")).unwrap();
    assert!(uptime.parse::<u64>().unwrap() >= 1, "{uptime}");
}
