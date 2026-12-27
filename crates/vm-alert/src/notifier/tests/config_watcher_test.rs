use std::io::Write;
use std::sync::Once;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tempfile::NamedTempFile;
use vm_http::promauth::{BasicAuthConfig, HttpClientConfig, Secret};
use vm_protocol::promutil::Labels;
use vm_runtime::flagutil::all_flags;

use super::super::config::{Config, parse_config, parse_labels};
use super::super::config_watcher::{ConfigWatcher, merge_http_client_configs};
use super::*;
use crate::testutil::{TestServer, lock_globals};

/// Go's test uses the interval only for `TestConfigWatcherStart`, but flags can be set only before their first use.
fn set_consul_check_interval() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| all_flags()["promscrape.consulSDCheckInterval"].set("100ms").unwrap());
}

fn file(content: &str) -> NamedTempFile {
    let f = NamedTempFile::new().unwrap();
    std::fs::write(f.path(), content).unwrap();
    f
}

fn path(f: &NamedTempFile) -> &str {
    f.path().to_str().unwrap()
}

fn new_watcher(path: &str) -> ConfigWatcher {
    ConfigWatcher::new(parse_config(path).unwrap(), Arc::new(|_| String::new())).unwrap()
}

fn addrs(cw: &ConfigWatcher) -> Vec<String> {
    cw.notifiers().iter().map(|n| n.addr()).collect()
}

#[test]
fn config_watcher_reload() {
    let f = file("static_configs:\n  - targets:\n      - localhost:9093\n      - localhost:9094\n");
    let cw = new_watcher(path(&f));
    assert_eq!(cw.notifiers().len(), 2);

    let f2 = file("static_configs:\n  - targets:\n      - 127.0.0.1:9093\n");
    cw.reload(path(&f2)).unwrap();
    assert_eq!(addrs(&cw), ["http://127.0.0.1:9093/api/v2/alerts"]);

    // check global alert relabel
    let f3 = file(
        r#"
alert_relabel_configs:
  - action: uppercase
    source_labels: ["priority"]
    target_label: "priority"
  - source_labels: ["alertname"]
    regex: "Watchdog"
    target_label: "priority"
    replacement: "P3"
static_configs:
  - targets:
      - 127.0.0.1:9093
"#,
    );
    cw.reload(path(&f3)).unwrap();
    assert_eq!(cw.alert_relabel_configs().unwrap().len(), 2);
    cw.must_stop();
}

#[test]
fn config_watcher_reload_retry_after_failure() {
    let f = file("static_configs:\n  - targets:\n      - localhost:9093\n");
    let cw = new_watcher(path(&f));
    assert!(cw.alert_relabel_configs().is_none());

    // the config is parsed successfully, but fails to start
    // because of the invalid target address after the valid one
    let bad = r#"
alert_relabel_configs:
  - target_label: "foo"
    replacement: "bar"
static_configs:
  - targets:
      - 127.0.0.1:19093
      - "%zz"
"#;
    std::fs::write(f.path(), bad).unwrap();
    assert!(cw.reload(path(&f)).is_err());
    // reload of the same config must be retried and fail again
    assert!(cw.reload(path(&f)).is_err());
    // notifiers of the previously applied config must keep working
    assert_eq!(addrs(&cw), ["http://localhost:9093/api/v2/alerts"]);
    // global alert relabel configs of the failed config is not applied
    assert!(cw.alert_relabel_configs().is_none());

    std::fs::write(f.path(), "static_configs:\n  - targets:\n      - 127.0.0.1:9093\n").unwrap();
    cw.reload(path(&f)).unwrap();
    assert_eq!(addrs(&cw), ["http://127.0.0.1:9093/api/v2/alerts"]);
    cw.must_stop();
}

#[test]
fn config_watcher_reload_keeps_notifiers_on_sd_failure() {
    set_consul_check_interval();
    // consul server which fails all requests
    let consul = TestServer::new(|w, _| w.write_header(500));
    let f = file("static_configs:\n  - targets:\n      - localhost:9093\n");
    let cw = new_watcher(path(&f));

    let config = r"
static_configs:
  - targets:
      - 127.0.0.1:19094
consul_sd_configs:
  - server: URL
    services:
      - alertmanager
";
    std::fs::write(f.path(), config.replace("URL", &consul.url)).unwrap();
    assert!(cw.reload(path(&f)).is_err());
    assert_eq!(addrs(&cw), ["http://localhost:9093/api/v2/alerts"]);
    // static notifier of the failed config must be closed
    let mut page = String::new();
    vm_runtime::metrics::write_prometheus(&mut page);
    assert!(!page.contains("127.0.0.1:19094"), "{page}");
    cw.must_stop();
}

#[test]
fn config_watcher_start() {
    set_consul_check_interval();
    let consul = new_fake_consul_server();
    let config = r#"
scheme: https
path_prefix: proxy
consul_sd_configs:
  - server: URL
    services:
      - alertmanager
  - server: URL
    services:
      - alertmanager
    alert_relabel_configs:
    - target_label: "foo"
      replacement: "tar"
"#;
    let f = file(&config.replace("URL", &consul.url));
    let cw = new_watcher(path(&f));

    let want = |port: u16| format!("https://127.0.0.1:{port}/proxy/api/v2/alerts");
    let relabeling = "- target_label: foo\n  replacement: tar\n";
    let notifiers = cw.notifiers();
    let got: Vec<(String, String)> = notifiers.iter().map(|n| (n.addr(), n.relabel_configs())).collect();
    let none = String::new;
    assert_eq!(got, [(want(9093), none()), (want(9095), none()), (want(9097), relabeling.to_owned())]);

    // Go waits for a second.
    assert!(wait_for(|| cw.notifiers().len() == 1, Duration::from_secs(10)), "{:?}", addrs(&cw));
    let n3 = &cw.notifiers()[0];
    assert_eq!((n3.addr(), n3.relabel_configs()), (want(9097), relabeling.to_owned()));
    cw.must_stop();
}

/// Tests the concurrent execution of configuration updates.
#[test]
fn config_watcher_reload_concurrent() {
    let _lock = lock_globals();
    set_consul_check_interval();
    let (consul1, consul2) = (new_fake_consul_server(), new_fake_consul_server());
    let sd = format!(
        "consul_sd_configs:\n  - server: {}\n    services:\n      - alertmanager\n  - server: {}\n    services:\n      - consul\n",
        consul1.url, consul2.url
    );
    let consul_file = file(&sd);
    let mixed_file =
        file(&format!("static_configs:\n  - targets:\n      - localhost:9093\n      - localhost:9095\n{sd}"));
    let paths = [path(&mixed_file), path(&consul_file), "notifier/testdata/static.good.yaml", "unknownFields.bad.yaml"];
    let cw = new_watcher(paths[0]);

    const WORKERS: usize = 500;
    const ITERATIONS: usize = 10;
    std::thread::scope(|s| {
        for n in 0..WORKERS {
            let (cw, paths) = (&cw, &paths);
            s.spawn(move || {
                for i in 0..ITERATIONS {
                    // update can fail and this is expected
                    let _ = cw.reload(paths[(n * 7 + i * i) % paths.len()]);
                    let _ = cw.notifiers();
                    let _ = cw.alert_relabel_configs();
                }
            });
        }
    });
    cw.must_stop();
}

fn new_fake_consul_server() -> TestServer {
    let node = r#"{"ID": "e8e3629a-3f50-9d6e-aaf8-f173b5b05c72", "Node": "machine", "Address": "127.0.0.1",
        "Datacenter": "dc1", "TaggedAddresses": {"lan": "127.0.0.1", "lan_ipv4": "127.0.0.1", "wan": "127.0.0.1",
        "wan_ipv4": "127.0.0.1"}, "Meta": {"consul-network-segment": ""}, "CreateIndex": 13, "ModifyIndex": 14}"#;
    let service = |id: &str, tag: &str, port: u16| {
        format!(
            r#"{{"Node": {node}, "Service": {{"ID": "{id}", "Service": "alertmanager", "Tags": ["alertmanager", "{tag}"],
            "Address": "", "Meta": null, "Port": {port}, "Weights": {{"Passing": 1, "Warning": 1}},
            "EnableTagOverride": false, "Proxy": {{"Mode": "", "MeshGateway": {{}}, "Expose": {{}}}}, "Connect": {{}},
            "CreateIndex": 16, "ModifyIndex": 16}}}}"#
        )
    };
    let first = format!("[{},{}]", service("am1", "__scheme__=http", 9093), service("am2", "bad-node", 9095));
    let then = format!("[{}]", service("am3", "__scheme__=http", 9097));
    let requests = AtomicUsize::new(0);
    TestServer::new(move |w, r| {
        let body = match r.path() {
            "/v1/agent/self" => r#"{"Config": {"Datacenter": "dc1"}}"#,
            "/v1/catalog/services" => {
                w.set_header("X-Consul-Index", "1");
                r#"{"alertmanager": ["alertmanager", "__scheme__=http"]}"#
            }
            "/v1/health/service/alertmanager" => {
                let is_first = requests.fetch_add(1, Ordering::SeqCst) == 0;
                w.set_header("X-Consul-Index", if is_first { "1" } else { "2" });
                if is_first { &first } else { &then }
            }
            _ => return w.write_header(404),
        };
        w.write_all(body.as_bytes()).unwrap();
    })
}

#[test]
fn merge_http_client_configs_test() {
    let parent = HttpClientConfig { headers: vec!["Header:Foo".to_owned()], ..HttpClientConfig::default() };
    let basic_auth = BasicAuthConfig {
        username: "foo".to_owned(),
        password: Some(Secret("bar".to_owned())),
        ..BasicAuthConfig::default()
    };
    let child = HttpClientConfig { basic_auth: Some(basic_auth), ..HttpClientConfig::default() };
    let merged = merge_http_client_configs(&parent, &child);
    assert!(!merged.headers.is_empty());
    assert!(merged.basic_auth.is_some());
}

#[test]
fn parse_labels_failure() {
    // invalid address
    assert!(parse_labels("invalid:*//url", &Labels::default(), &Config::default()).is_err());
}

#[test]
fn parse_labels_success() {
    let f = |target: &str, config: Config, want: &str| {
        assert_eq!(parse_labels(target, &Labels::default(), &config).unwrap().unwrap().0, want);
    };

    // use some default params
    f(
        "alertmanager:9093",
        Config { path_prefix: "test".to_owned(), ..Config::default() },
        "http://alertmanager:9093/test/api/v2/alerts",
    );

    // use target address
    f(
        "https://alertmanager:9093/api/v1/alerts",
        Config { scheme: "http".to_owned(), path_prefix: "test".to_owned(), ..Config::default() },
        "https://alertmanager:9093/api/v1/alerts",
    );
}

fn wait_for(f: impl Fn() -> bool, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn path_prefix_is_rooted_in_labels() {
    for (prefix, want) in
        [("proxy", "/proxy/api/v2/alerts"), ("/proxy/", "/proxy/api/v2/alerts"), ("../a", "/a/api/v2/alerts")]
    {
        let config = Config { scheme: "http".to_owned(), path_prefix: prefix.to_owned(), ..Config::default() };
        let (url, labels) = parse_labels("host:9093", &Labels::default(), &config).unwrap().unwrap();
        assert_eq!(url, format!("http://host:9093{want}"));
        assert_eq!(labels.get("__alerts_path__"), want.as_bytes());
    }
}

/// The API and the UI show the labels of targets.
#[test]
fn labels_of_targets_hide_credentials() {
    let f = file("static_configs:\n  - targets: ['http://user:PASS1@127.0.0.1:9093/x?token=PASS2']\n");
    let cw = new_watcher(path(&f));
    let targets = cw.targets();
    let target = &targets[&TargetType::Static][0];
    let shown = vm_protocol::promrelabel::labels_to_string(&target.labels.labels);
    assert!(!shown.contains("PASS") && shown.contains("@127.0.0.1:9093"), "{shown}");
    assert!(target.url.contains("PASS1"));
    cw.must_stop();
}

/// Only the test files of vmalert-tool are parsed strictly.
#[test]
fn duplicate_keys_of_the_config_are_allowed() {
    let f = file("timeout: 1s\ntimeout: 5s\nstatic_configs: []\n");
    assert_eq!(parse_config(path(&f)).unwrap().timeout, Duration::from_secs(5));
}
