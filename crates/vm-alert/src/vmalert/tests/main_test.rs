use std::time::Instant;

use tempfile::NamedTempFile;

use super::super::reload::{is_config_successful, last_config_error};
use super::*;
use crate::remotewrite::{Client, Config};

#[test]
fn get_external_url() {
    let get = super::super::get_external_url;
    let _lock = lock_globals();
    assert!(get("victoriametrics.com/path").is_err());

    let url = "https://victoriametrics.com/path";
    assert_eq!(get(url).unwrap().to_string(), url);

    let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap();
    assert_eq!(get("").unwrap().to_string(), format!("http://{}:8880", hostname.trim()));
}

/// The links of alerts are shown and sent to the notifiers.
#[test]
fn external_url_has_no_credentials() {
    let f = super::super::without_userinfo;
    assert_eq!(f("http://user:PASS@host/a?b=c"), "http://host/a?b=c");
    assert_eq!(f("http://token@host"), "http://host");
    for url in ["", "http://host/a@b", "HTTP://host/%zz", "host"] {
        assert_eq!(f(url), url);
    }
}

const RULES1: &str = r"
groups:
  - name: group-1
    rules:
      - alert: ExampleAlertAlwaysFiring
        expr: sum by(job) (up == 1)
      - record: handler:requests:rate5m 
        expr: sum(rate(prometheus_http_requests_total[5m])) by (handler)
";
const RULES2: &str = r"
groups:
  - name: group-1
    rules:
      - alert: ExampleAlertAlwaysFiring
        expr: sum by(job) (up == 1)
  - name: group-2
    rules:
      - record: handler:requests:rate5m 
        expr: sum(rate(prometheus_http_requests_total[5m])) by (handler)
";

/// Go sleeps for a fixed time, which is enough if nothing else runs.
#[track_caller]
fn wait_for(what: &str, f: impl Fn() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < std::time::Duration::from_secs(10), "timeout: {what}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn config_reload() {
    let _lock = lock_globals();
    let file = NamedTempFile::new().unwrap();
    let write = |content: &str| std::fs::write(file.path(), content).unwrap();
    write(RULES1);
    let _interval = CONFIG_CHECK_INTERVAL.change(std::time::Duration::from_millis(200));
    let _path = RULE_PATH.change(array(&[file.path().to_str().unwrap()]));

    let ctx = Context::new();
    let config = Config { addr: "http://localhost".to_owned(), concurrency: 1, ..Config::default() };
    // Go uses a client which isn't initialized, so that writing fails too.
    let rw = Client::new(&Context::new(), config).unwrap();
    rw.close().unwrap();
    let m = new_manager(Some(Arc::new(rw)));
    let (_notifier, _restore) = init_fake_notifier();
    let sighup = procutil::new_sighup_chan();
    let has_groups = |n: usize| m.groups().len() == n && is_config_successful() && last_config_error().is_none();
    let mut error = None;
    std::thread::scope(|s| {
        s.spawn(|| super::super::reload::config_reload(&ctx, &m, Vec::new(), &Url::default(), &sighup));

        wait_for("exactly 1 group is loaded", || has_groups(1));

        write(RULES2);
        wait_for("exactly 2 groups are loaded", || has_groups(2));

        write(RULES1);
        procutil::self_sighup();
        wait_for("exactly 1 group is loaded after SIGHUP", || has_groups(1));

        write("corrupted");
        procutil::self_sighup();
        wait_for("there is a config error", || last_config_error().is_some() && !is_config_successful());
        error = last_config_error();
        // should remain unchanged
        assert_eq!(m.groups().len(), 1);

        ctx.cancel();
    });
    // The page shows the error without the text of the log message.
    assert!(error.as_ref().is_some_and(|e| e.starts_with("failed to parse [")), "{error:?}");
}
