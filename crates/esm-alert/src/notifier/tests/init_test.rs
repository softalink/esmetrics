use std::io::Read;

use esm_http::url::Url;
use esm_runtime::flagutil::{ArrayString, FlagValue};
use serde_json::Value;

use super::super::alertmanager::ALERT_MANAGER_PATH;
use super::super::flags::{ADDRS, BLACK_HOLE, CONFIG_PATH};
use super::super::init::{active_notifiers, swap_active_notifiers, swap_alert_url_generator};
use super::*;
use crate::testutil::{TestServer, lock_globals};

fn array(items: &[&str]) -> ArrayString {
    let mut a = ArrayString::default();
    items.iter().for_each(|s| a.set(&format!("{s:?}")).unwrap());
    a
}

#[test]
fn init() {
    let _lock = lock_globals();
    let _flag = ADDRS.change(array(&["127.0.0.1", "127.0.0.2"]));
    super::super::init(BTreeMap::new(), "").unwrap();
    assert_eq!(active_notifiers().unwrap().len(), 2);
    let targets = get_targets().unwrap();
    let addrs: Vec<String> = targets[&TargetType::Static].iter().map(|t| t.notifier.addr()).collect();
    assert_eq!(addrs, ["127.0.0.1/api/v2/alerts", "127.0.0.2/api/v2/alerts"]);
    swap_active_notifiers(None);
}

#[test]
fn init_negative() {
    let _lock = lock_globals();
    let f = |path: &str, addrs: &[&str], black_hole: bool| {
        let _path = CONFIG_PATH.change(path.to_owned());
        let _addrs = ADDRS.change(array(addrs));
        let _black_hole = BLACK_HOLE.change(black_hole);
        assert!(super::super::init(BTreeMap::new(), "").is_err(), "{path} {addrs:?} {black_hole}");
    };

    // *configPath, *addrs and *blackhole are mutually exclusive
    f("/dummy/path", &["127.0.0.1"], false);
    f("/dummy/path", &[], true);
    f("", &["127.0.0.1"], true);
    // addr cannot be ""
    f("", &[""], false);
    f("", &["127.0.0.1", ""], false);
}

#[test]
fn black_hole() {
    let _lock = lock_globals();
    let _flag = BLACK_HOLE.change(true);
    super::super::init(BTreeMap::new(), "").unwrap();
    assert_eq!(active_notifiers().unwrap().len(), 1);
    let targets = get_targets().unwrap();
    let targets = &targets[&TargetType::Static];
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].notifier.addr(), "blackhole");
    targets[0].notifier.close();
    swap_active_notifiers(None);
}

#[test]
fn get_alert_url_generator() {
    let _lock = lock_globals();
    let original = swap_alert_url_generator(None);
    let alert = Alert { group_id: 42, id: 2, value: 4.0, labels: strings(&[("tenant", "baz")]), ..Alert::default() };
    let u = Url::parse("https://victoriametrics.com/path").unwrap();
    init_alert_url_generator(&u, "", false).unwrap();
    assert_eq!(alert_url(&alert), "https://victoriametrics.com/path/vmalert/alert?group_id=42&alert_id=2");
    assert!(init_alert_url_generator(&Url::default(), "foo?{{invalid}}", true).is_err());
    init_alert_url_generator(&u, "foo?query={{$value}}&ds={{ $labels.tenant }}", true).unwrap();
    assert_eq!(alert_url(&alert), "https://victoriametrics.com/path/foo?query=4&ds=baz");
    swap_alert_url_generator(original);
}

#[test]
fn send_alerts() {
    let _lock = lock_globals();
    let original = swap_alert_url_generator(Some(Arc::new(|_| String::new())));
    let srv = TestServer::new(|_, r| {
        assert_eq!(r.path(), ALERT_MANAGER_PATH);
        let mut body = Vec::new();
        r.body.read_to_end(&mut body).unwrap();
        let alerts: Vec<Value> = serde_json::from_slice(&body).unwrap();
        assert_eq!(alerts.len(), 2);
        let labels = |i: usize| alerts[i]["labels"].as_object().unwrap();
        assert_eq!(labels(0).len(), 4);
        assert_eq!(labels(0)["env"], "prod");
        assert_eq!(labels(0)["c"], "baz");
        assert_eq!(labels(1).len(), 1);
    });
    let file = tempfile::NamedTempFile::new().unwrap();
    let config = r#"
static_configs:
  - targets:
      - URL
    alert_relabel_configs:
    - source_labels: [b]
      target_label: "c"
alert_relabel_configs:
  - source_labels: [a]
    target_label: "b"
  - target_label: "env"
    replacement: "prod"
"#;
    std::fs::write(file.path(), config.replace("URL", &format!("{}{ALERT_MANAGER_PATH}", srv.url))).unwrap();
    let _flag = CONFIG_PATH.change(file.path().to_str().unwrap().to_owned());
    super::super::init(BTreeMap::new(), "").unwrap();

    let alert = |name: &str, l: &[(&str, &str)]| Alert { name: name.into(), labels: strings(l), ..Alert::default() };
    let alerts = [alert("alert1", &[("a", "baz")]), alert("alert2", &[])];
    let errors = send(&Context::new(), &alerts, &Headers::new());
    assert!(errors.is_empty(), "{errors:?}");
    swap_active_notifiers(None);
    swap_alert_url_generator(original);
}
