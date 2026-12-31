mod alert_test;
mod alertmanager_test;
mod config_watcher_test;
mod init_test;

use super::blackhole::BlackHoleNotifier;
use super::config::parse_config;
use super::*;
use crate::testutil::expect_error;

fn strings(items: &[(&str, &str)]) -> BTreeMap<String, String> {
    items.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

fn labels(items: &[(&str, &str)]) -> Vec<Label> {
    items.iter().map(|(k, v)| Label::new(*k, *v)).collect()
}

#[test]
fn parse_config_success() {
    let f = |path: &str| {
        parse_config(path).unwrap();
    };
    f("notifier/testdata/mixed.good.yaml");
    f("notifier/testdata/consul.good.yaml");
    f("notifier/testdata/dns.good.yaml");
    f("notifier/testdata/static.good.yaml");
}

#[test]
fn parse_config_failure() {
    let f = |path: &str, want: &str| expect_error(parse_config(path), want);
    f("notifier/testdata/unknownFields.bad.yaml", "unknown field");
    f("non-existing-file", "error reading");
    f("notifier/testdata/consul.bad.yaml", "failed to parse alert_relabel_configs in consul_sd_config");
    f("notifier/testdata/dns.bad.yaml", "failed to parse alert relabeling config");
}

fn send_to(bh: &BlackHoleNotifier) {
    let now = esm_gotemplate::time::Time::now();
    let alert = Alert {
        name: "alert0".to_owned(),
        start: now,
        end: now,
        annotations: strings(&[("a", "b"), ("c", "d"), ("e", "f")]),
        ..Alert::default()
    };
    bh.send(&Context::new(), &[alert], &[Vec::new()], &Headers::new()).unwrap();
}

#[test]
fn black_hole_notifier_send() {
    let bh = BlackHoleNotifier::new();
    send_to(&bh);
    assert_eq!(bh.metrics.alerts_sent.get(), 1);
    bh.close();
}

#[test]
fn black_hole_notifier_close() {
    let _lock = crate::testutil::lock_globals();
    let bh = BlackHoleNotifier::new();
    send_to(&bh);
    let is_exported = || {
        let mut page = String::new();
        esm_runtime::metrics::write_prometheus(&mut page);
        page.contains(r#"vmalert_alerts_sent_total{addr="blackhole"} 1"#)
    };
    assert!(is_exported());
    bh.close();
    assert!(!is_exported());
}
