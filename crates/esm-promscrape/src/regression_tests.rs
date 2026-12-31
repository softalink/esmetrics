//! Regressions found in review.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

use esm_util::chunkedbuffer;

use crate::ScrapeWork;
use crate::client::Client;
use crate::config::Config;
use crate::discovery::{SD_KEYS, ScrapeWorkFunc, SdConfig};

/// Answers every request with `head` and `body`, closing afterwards if `close`.
fn serve(head: String, body: &'static str, close: bool) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for c in l.incoming() {
            let mut c = c.unwrap();
            let head = head.clone();
            std::thread::spawn(move || {
                let mut b = [0u8; 65536];
                while c.read(&mut b).unwrap_or(0) > 0 {
                    let _ = write!(c, "HTTP/1.1 {head}Content-Length: {}\r\n\r\n{body}", body.len());
                    if close {
                        let _ = c.shutdown(std::net::Shutdown::Both);
                    }
                }
            });
        }
    });
    url
}

fn sd(key: &str, yaml: &str) -> Arc<dyn SdConfig> {
    let kind = SD_KEYS.iter().position(|k| *k == key).unwrap();
    crate::discovery::parse(kind, &esm_http::promauth::yaml::parse(yaml).unwrap(), true).unwrap()
}

fn noop() -> ScrapeWorkFunc {
    Arc::new(|_| None)
}

fn read(sw: ScrapeWork) -> Result<(), String> {
    let c = Client::new(Arc::new(sw)).unwrap();
    let mut b = chunkedbuffer::Buffer::default();
    c.read_data(&mut b).map(|_| ()).map_err(|e| format!("{e:#}"))
}

fn target(url: String, timeout: Duration) -> ScrapeWork {
    ScrapeWork {
        scrape_url: url,
        scrape_timeout: timeout,
        scrape_interval: Duration::from_secs(60),
        max_scrape_size: 1 << 20,
        ..Default::default()
    }
}

#[test]
fn marshaled_config_hides_credentials() {
    let y = r#"
scrape_configs:
- job_name: a
  metrics_path: /m?authKey=SK01
  headers: ['PRIVATE-TOKEN: SK02', 'X-Access-Token: SK03', 'My-Token: SK04', 'X-Auth-Key: SK05', 'X-Secret: SK06', 'Token: SK07', 'Referer: http://u:SK09@h', 'PRIVATE-TOKEN SK57']
  proxy_headers: ['X-Token: SK08']
  params: {api-key: [SK10], sig: [SK11], key: [SK12], auth: [SK13], X-Api-Key: [SK14], pass: [SK15]}
  static_configs:
  - targets: ['http://u:SK16/x@h/m', 'http://u:SK55?x@h/m']
    labels: {__param_token: SK17, __address__: 'http://u:SK18@h', __metrics_path__: '/m?token=SK56'}
  file_sd_configs:
  - files: ['http://u:SK19@h/sd.json?token=SK20']
  http_sd_configs:
  - url: 'http://h?sig=SK43'
    oauth2: {client_id: a, client_secret: SK44, token_url: 'http://u:SK45@h', endpoint_params: {assertion: SK48, client_assertion: SK49}}
scrape_config_files: ['http://u:SK54@h/x']
"#;
    let mut cfg = Config::default();
    let scs = cfg.unmarshal(y.as_bytes(), true).unwrap_or_else(|e| panic!("{e:#}"));
    let out = cfg.marshal_with(scs.iter().flatten());
    let leaks: Vec<&str> = out.lines().filter(|l| l.contains("SK")).collect();
    assert!(leaks.is_empty(), "{leaks:#?}");
}

#[test]
fn target_labels_hide_credentials() {
    let y = r#"
scrape_configs:
- job_name: a
  metrics_path: /m?authKey=SK01
  params: {api-key: [SK02], sig: [SK03]}
  static_configs:
  - targets: ['h:1', 'http://u:SK05/x@h/m', 'http://u:SK06?x@h/m']
"#;
    let mut cfg = Config::default();
    cfg.parse_data(y.as_bytes(), "x").unwrap();
    for sw in cfg.get_static_scrape_work() {
        let original = sw.original_labels.as_ref().unwrap().json();
        for s in [sw.shown_url().into_owned(), sw.shown_labels(), original] {
            assert!(!s.contains("SK"), "{s}");
        }
    }
}

#[test]
fn oauth2_errors_hide_credentials() {
    for token_url in ["http://u:SKu@127.0.0.1:1/?token=SKq", "http://u:SKp@ bad host"] {
        let y = format!(
            "scrape_configs:\n- job_name: a\n  oauth2: {{client_id: a, client_secret: x, token_url: '{token_url}'}}\n  static_configs: [{{targets: ['127.0.0.1:1']}}]\n"
        );
        let mut cfg = Config::default();
        cfg.parse_data(y.as_bytes(), "x").unwrap();
        for sw in cfg.get_static_scrape_work() {
            let c = Client::new(sw).unwrap();
            let err = format!("{:#}", c.read_data(&mut chunkedbuffer::Buffer::default()).unwrap_err());
            assert!(!err.contains("SK"), "{err}");
        }
        for (key, base) in
            [("http_sd_configs", "url: http://127.0.0.1:1/"), ("consul_sd_configs", "server: 127.0.0.1:1")]
        {
            let s = sd(key, &format!("{base}\noauth2: {{client_id: a, client_secret: x, token_url: '{token_url}'}}\n"));
            s.must_start(".", &noop());
            let err = format!("{:#}", s.get_labels(".").unwrap_err());
            s.must_stop();
            assert!(!err.contains("SK"), "{key}: {err}");
        }
    }
}

/// A listener with a full backlog never completes further handshakes.
/// Windows refuses them instead.
#[cfg(unix)]
fn full_backlog() -> (TcpListener, Vec<std::net::TcpStream>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    // SAFETY: listen only takes the descriptor number of the live listener.
    unsafe { libc::listen(std::os::fd::AsRawFd::as_raw_fd(&l), 0) };
    let addr = l.local_addr().unwrap();
    let fill =
        (0..4).filter_map(|_| std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)).ok()).collect();
    (l, fill)
}

#[cfg(unix)]
#[test]
fn stop_interrupts_a_connect() {
    let (l, _fill) = full_backlog();
    let s = sd("http_sd_configs", &format!("url: http://{}/x\n", l.local_addr().unwrap()));
    s.must_start(".", &noop());
    std::thread::sleep(Duration::from_millis(300));
    let start = std::time::Instant::now();
    s.must_stop();
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
}

#[test]
fn zero_scrape_timeout_fails_at_once() {
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    for v in ["0s", "-1s"] {
        let y = format!(
            "scrape_configs:\n- job_name: a\n  relabel_configs: [{{target_label: __scrape_timeout__, replacement: '{v}'}}]\n  static_configs: [{{targets: ['{}']}}]\n",
            silent.local_addr().unwrap()
        );
        let mut cfg = Config::default();
        cfg.parse_data(y.as_bytes(), "x").unwrap();
        for sw in cfg.get_static_scrape_work() {
            let sw = (*sw).clone();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || tx.send(read(sw)));
            let res = rx.recv_timeout(Duration::from_secs(5)).expect("the scrape hangs");
            assert!(res.is_err(), "{v}: {res:?}");
        }
    }
}

#[test]
fn closed_discovery_connections_are_released() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut c, _) = l.accept().unwrap();
        let mut b = [0u8; 8192];
        assert!(c.read(&mut b).unwrap() > 0);
        write!(c, "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 2\r\n\r\n{{}}").unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        // The client closes its side.
        c.read(&mut b).map_err(|e| e.kind())
    });
    let c = crate::discoveryutil::Client::new(&url, None, None, None, &Default::default()).unwrap();
    c.get_api_response("/x").unwrap();
    assert_eq!(server.join().unwrap(), Ok(0));
}

#[test]
fn response_headers_are_limited() {
    let url = serve(format!("200 OK\r\nX-Big: {}\r\n", "a".repeat(8 << 10)), "foo 1\n", false);
    let err = read(target(url, Duration::from_secs(5))).unwrap_err();
    assert!(err.contains("net/http: server response headers exceeded 4096 bytes; aborted"), "{err}");
}

#[test]
fn merge_keys_and_bom() {
    let y = "\u{feff}global:\n  external_labels: &l {x: y}\nscrape_configs:\n- &a\n  job_name: a\n  scrape_interval: 7s\n  static_configs: [{targets: ['h:1'], labels: {<<: *l, z: w}}]\n- <<: *a\n  job_name: b\n";
    let mut cfg = Config::default();
    cfg.parse_data(y.as_bytes(), "x").unwrap_or_else(|e| panic!("{e:#}"));
    let sws = cfg.get_static_scrape_work();
    assert_eq!(sws.len(), 2);
    for (sw, job) in sws.iter().zip(["a", "b"]) {
        assert_eq!(sw.job_name_original, job);
        assert_eq!(sw.scrape_interval, Duration::from_secs(7));
        assert!(sw.labels.to_string().contains(r#"x="y",z="w""#), "{}", sw.labels);
    }
    // A quoted key is an ordinary field.
    assert!(Config::default().unmarshal(b"'<<': {}\n", true).is_err());
}

#[test]
fn stopped_http_sd_keeps_its_targets() {
    let url = serve("200 OK\r\n".into(), r#"[{"targets":["a:1"]}]"#, false);
    let s = sd("http_sd_configs", &format!("url: {url}\n"));
    s.must_start(".", &noop());
    assert_eq!(s.get_labels(".").unwrap().len(), 1);
    s.must_stop();
    assert_eq!(s.get_labels(".").unwrap().len(), 1);
}

#[test]
fn stopped_config_creates_no_client() {
    let url = serve("200 OK\r\n".into(), r#"{"apps":[]}"#, false);
    for (key, yaml) in [
        ("marathon_sd_configs", format!("servers: ['{url}']\n")),
        ("consul_sd_configs", format!("server: '{url}'\ndatacenter: dc\n")),
    ] {
        let s = sd(key, &yaml);
        s.must_stop();
        let err = s.get_labels(".").expect_err(key);
        assert!(format!("{err:#}").contains("context canceled"), "{key}: {err:#}");
    }
}

/// A server may echo the request, credentials included, in the body of its error.
#[test]
fn scrape_errors_do_not_echo_the_response_body() {
    let url = serve("401 Unauthorized\r\n".into(), "Bearer S3CRET_TOKEN", false);
    let err = read(target(url, Duration::from_secs(5))).unwrap_err();
    assert!(!err.contains("S3CRET_TOKEN"), "{err}");
    assert!(err.contains("401") && err.contains("response body: 19 bytes"), "{err}");
}

/// yaml.v2 quotes a string which looks like a base 60 float; a target address doesn't.
#[test]
fn marshals_target_addresses_unquoted() {
    let yaml = "targets: ['127.0.0.1:80', 'host:80', '1:20', '-1_0:59.5', '1:60']";
    let parsed = esm_http::promauth::yaml::parse(yaml).unwrap();
    assert_eq!(
        crate::yamlconv::emit(&parsed),
        "targets:\n- 127.0.0.1:80\n- host:80\n- \"1:20\"\n- \"-1_0:59.5\"\n- 1:60\n"
    );
}

/// Relative paths are anchored at the directory of `-promscrape.config`, also when it is a URL.
/// They get logged, so the directory must not hold the credentials of that URL.
#[test]
fn base_dir_of_a_config_url_has_no_credentials() {
    let mut c = Config::default();
    c.parse_data(b"", "http://user:s3cret@h:1/prom.yml?authKey=k3y").unwrap();
    assert!(!c.base_dir.contains("s3cret") && !c.base_dir.contains("k3y"), "{}", c.base_dir);
    // A local path is left alone.
    let dir = if cfg!(windows) { r"C:\etc\a@b" } else { "/etc/a@b" };
    c.parse_data(b"", &format!("{dir}/prom.yml")).unwrap();
    assert_eq!(c.base_dir, dir);
}

#[test]
fn camel_case_and_compound_secret_names_are_masked() {
    for name in ["accessToken", "clientSecret", "authToken", "private_key", "passphrase"] {
        let url = format!("http://h/p?{name}=s3cret");
        assert!(!crate::redact::redact_url(&url).contains("s3cret"), "{name}");
    }
}

/// Relabeling rules may set a credential. Neither `/config` nor the debug pages show it.
#[test]
fn credentials_of_relabel_rules_are_masked() {
    let rules = "- target_label: __param_token\n  replacement: s3cret1\n\
                 - target_label: __address__\n  replacement: user:s3cret2@h:9115\n\
                 - target_label: env\n  replacement: kept\n";
    let shown = crate::yamlconv::mask_relabel_text(rules.to_owned());
    assert!(!shown.contains("s3cret") && shown.contains("kept"), "{shown}");
    // Rules without credentials keep their text.
    let rules = "- target_label: env\n  replacement: \"a b\"\n";
    assert_eq!(crate::yamlconv::mask_relabel_text(rules.to_owned()), rules);

    let config = "scrape_configs:\n- job_name: j\n  relabel_configs:\n  - target_label: __param_token\n    replacement: s3cret1\n  \
                  metric_relabel_configs:\n  - target_label: __address__\n    replacement: user:s3cret2@h:9115\n";
    let mut c = Config::default();
    c.parse_data(config.as_bytes(), "prom.yml").unwrap();
    assert!(!c.marshal().contains("s3cret"), "{}", c.marshal());
}

/// The value of a query parameter may be a URL with credentials, percent-encoded or not.
#[test]
fn credentials_of_urls_in_params_are_masked() {
    let config = r#"
scrape_configs:
- job_name: a
  metrics_path: /probe?token=SK01&next=http://u:SK02@h
  params:
    target: ['https://user:SK03@host/x?authKey=SK04', 'https%3A%2F%2Fuser%3ASK05%40host', 'http://h/?u=http%3A%2F%2Fu%3ASK06%40h', 'host/x?token=SK13', a@example.com]
    match[]: ['{instance="http://h:9090",mail="a@b"}']
  oauth2: {client_id: a, client_secret: x, token_url: 'http://h', endpoint_params: {resource: 'http://u:SK07@h', r: 'http%3A%2F%2Fu%3ASK08%40h'}}
  static_configs:
  - targets: ['h:1']
    labels: {__param_a: 'https%3A%2F%2Fuser%3ASK09%40host', __param_b: 'http://u:SK10@h', kept: a@example.com}
  relabel_configs:
  - {target_label: __param_c, replacement: 'https%3A%2F%2Fuser%3ASK11%40host'}
  - {target_label: __param_d, replacement: 'http://h/?u=http%3A%2F%2Fu%3ASK12%40h'}
"#;
    let mut cfg = Config::default();
    cfg.parse_data(config.as_bytes(), "x").unwrap();
    let shown = cfg.marshal();
    let leaks: Vec<&str> = shown.lines().filter(|l| l.contains("SK")).collect();
    assert!(leaks.is_empty(), "{leaks:#?}");
    assert!(shown.contains("- https://xxxxx@host/x?authKey=xxxxx\n"), "{shown}");
    assert!(shown.contains(r#"{instance="http://h:9090",mail="a@b"}"#), "{shown}");
    assert!(shown.contains("- a@example.com\n") && shown.contains("kept: a@example.com\n"), "{shown}");

    let works = cfg.get_static_scrape_work();
    assert_eq!(works.len(), 1);
    for sw in works {
        // The scrape itself still needs them.
        for n in ["SK01", "SK03", "SK05", "SK09", "SK10", "SK11", "SK12"] {
            assert!(sw.scrape_url.contains(n), "{n}: {}", sw.scrape_url);
        }
        for s in [sw.shown_url().into_owned(), sw.shown_labels(), sw.original_labels.as_ref().unwrap().json()] {
            assert!(!s.contains("SK"), "{s}");
            assert!(s.contains("example.com"), "{s}");
        }
    }
}

#[test]
fn scrape_errors_hide_credentials_of_urls_in_params() {
    let url = serve("500 Internal Server Error\r\n".into(), "", false);
    for base in [url.as_str(), "http://127.0.0.1:1"] {
        let target_url = format!("{base}/probe?a=http://u:SK1@h&target=https%3A%2F%2Fu%3ASK2%40h%2F%3Ftoken%3DSK3");
        let err = read(target(target_url, Duration::from_secs(5))).unwrap_err();
        assert!(!err.contains("SK") && err.contains("target=https%3A%2F%2Fxxxxx%40h%2F%3Ftoken%3Dxxxxx"), "{err}");
    }
}

/// A target gets a new scraper if only the credentials of its proxy changed.
#[test]
fn key_of_a_target_changes_with_the_proxy_url() {
    let key = |proxy: &str| ScrapeWork { proxy_url: Some(proxy.parse().unwrap()), ..Default::default() }.key();
    let first = key("http://u:SK1@proxy:80/?token=SK2");
    assert_eq!(first, key("http://u:SK1@proxy:80/?token=SK2"));
    assert!(!first.contains("SK"), "{first}");
    for other in ["http://u:SK3@proxy:80/?token=SK2", "http://u:SK1@proxy:80/?token=SK3", "http://v:SK1@proxy:80"] {
        assert_ne!(first, key(other), "{other}");
    }
}

#[test]
fn encoded_urls_are_masked_in_address_labels() {
    for name in ["instance", "__address__", "__metrics_path__"] {
        for value in
            ["http%3A%2F%2Fu%3ASK1%40h", "http://h/x%3Fu=http%3A%2F%2Fu%3ASK2%40h", "h/?u=http://h/%3Ftoken=SK3"]
        {
            let shown = crate::redact::redact_label_value(name, value);
            assert!(!shown.contains("SK"), "{name}: {shown}");
            let rules = format!("- target_label: {name}\n  replacement: '{value}'\n");
            let shown = crate::yamlconv::mask_relabel_text(rules);
            assert!(!shown.contains("SK"), "{shown}");
        }
        for value in ["h:9100", "/a%40b", "http://h/x%3Fu=a%40b"] {
            assert_eq!(crate::redact::redact_label_value(name, value), value);
        }
    }
    let config = "scrape_configs:\n- job_name: j\n  metrics_path: '/x%3Fu=http%3A%2F%2Fu%3ASK4%40h'\n  \
                  static_configs: [{targets: ['http%3A%2F%2Fu%3ASK5%40h']}]\n";
    let mut c = Config::default();
    c.unmarshal(config.as_bytes(), true).unwrap();
    let shown = c.marshal();
    assert!(!shown.contains("SK"), "{shown}");
}

#[test]
fn invalid_tenant_id_is_reported_like_in_go() {
    let data =
        "scrape_configs:\n- job_name: j\n  static_configs:\n  - targets: ['h:1']\n    labels: {__tenant_id__: 'a:b'}\n";
    let mut cfg = Config::default();
    cfg.parse_data(data.as_bytes(), "scrape.yml").unwrap();
    let swc = cfg.scrape_configs[0].swc.clone().unwrap();
    let mut labels = esm_protocol::promutil::Labels::new(1);
    labels.add("__tenant_id__", "a:b");
    let err = swc.get_scrape_work("h:1", None, Some(&labels)).err().unwrap();
    // `NewToken` of the cluster version has a longer text.
    let want = r#"cannot parse __tenant_id__="a:b" for job="j": cannot parse accountID from "a": strconv.ParseUint: parsing "a": invalid syntax"#;
    assert_eq!(format!("{err:#}"), want);
}
