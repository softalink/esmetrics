use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use vm_protocol::prompb::WriteRequest;

use super::scrapework::PROCESS_STATE;
use crate::config::Config;
use crate::scraper::ScraperGroup;
use crate::scrapework::PushDataFn;

/// Answers every scrape with one metric, on keep-alive connections.
fn metrics_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            std::thread::spawn(move || {
                let mut buf = [0; 4096];
                while let Ok(1..) = conn.read(&mut buf) {
                    let body = "foo 1\n";
                    let res = write!(conn, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                    if res.is_err() {
                        break;
                    }
                }
            });
        }
    });
    address
}

/// The `instance` labels of the pushed series of each metric.
#[derive(Default)]
struct Pushed {
    up: Mutex<HashSet<String>>,
    stale: Mutex<HashSet<String>>,
}

fn record(pushed: &Arc<Pushed>) -> PushDataFn {
    let pushed = Arc::clone(pushed);
    Arc::new(move |_, wr: &WriteRequest| {
        for ts in wr.timeseries() {
            let get = |name: &[u8]| {
                let l = ts.labels.iter().find(|l| *l.name == *name);
                l.map_or_else(String::new, |l| String::from_utf8_lossy(&l.value).into_owned())
            };
            if get(b"__name__") != "foo" {
                continue;
            }
            let value = ts.samples[0].value;
            if vm_encoding::decimal::is_stale_nan(value) {
                pushed.stale.lock().insert(get(b"instance"));
            } else if value == 1.0 {
                pushed.up.lock().insert(get(b"instance"));
            }
        }
    })
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The number of scrape workers of the process.
fn workers() -> usize {
    let Ok(tasks) = std::fs::read_dir("/proc/self/task") else { return 0 };
    let name = |t: std::fs::DirEntry| std::fs::read_to_string(t.path().join("comm")).unwrap_or_default();
    tasks.filter_map(Result::ok).map(name).filter(|n| n.trim() == "scraper").count()
}

fn static_config(address: &str, targets: usize, extra: &str) -> Config {
    let targets: Vec<String> = (0..targets).map(|i| format!("'{address}/metrics/{i}'")).collect();
    let data = format!(
        "scrape_configs:\n- job_name: many\n  scrape_interval: 1s\n  static_configs:\n  - targets: [{}]\n  \
         relabel_configs:\n  - source_labels: [__address__]\n    target_label: instance\n{extra}",
        targets.join(",")
    );
    let mut cfg = Config::default();
    cfg.parse_data(data.as_bytes(), "x").unwrap();
    cfg
}

#[test]
fn many_targets_share_few_threads() {
    // Stale markers are parsed by the process-wide workers, which other tests start and stop.
    let _state = PROCESS_STATE.lock();
    const TARGETS: usize = 2000;
    // Both ends of the connections are in this process.
    vm_runtime::procutil::raise_open_files_limit().unwrap();
    let pushed = Arc::new(Pushed::default());
    let group = ScraperGroup::new("many_targets", record(&pushed), Arc::new(AtomicBool::new(false)));
    let cfg = static_config(&metrics_server(), TARGETS, "");
    let sws = cfg.get_static_scrape_work();
    assert_eq!(sws.len(), TARGETS);
    group.update(&sws);
    let mut max_workers = 0;
    wait_for("all the targets to be scraped", || {
        max_workers = max_workers.max(workers());
        pushed.up.lock().len() == TARGETS
    });
    assert!((1..=1024).contains(&max_workers), "{max_workers} workers");

    // Disappeared targets get stale markers.
    group.update(&sws[..TARGETS / 2]);
    assert_eq!(pushed.stale.lock().len(), TARGETS / 2);
    group.stop();
    assert_eq!(pushed.stale.lock().len(), TARGETS);
}

/// A target which doesn't answer neither delays the others nor the stop.
#[test]
fn hanging_target_blocks_nothing() {
    // Stale markers are parsed by the process-wide workers, which other tests start and stop.
    let _state = PROCESS_STATE.lock();
    let hanging = TcpListener::bind("127.0.0.1:0").unwrap();
    let pushed = Arc::new(Pushed::default());
    let group = ScraperGroup::new("hanging", record(&pushed), Arc::new(AtomicBool::new(false)));
    let mut sws = static_config(&metrics_server(), 1, "").get_static_scrape_work();
    let address = hanging.local_addr().unwrap().to_string();
    sws.extend(static_config(&address, 1, "").get_static_scrape_work());
    group.update(&sws);
    let (conn, _) = hanging.accept().unwrap();
    wait_for("the healthy target", || !pushed.up.lock().is_empty());
    let start = Instant::now();
    group.stop();
    assert!(start.elapsed() < Duration::from_millis(900), "stop waited for the response");
    drop(conn);
}

/// The whole life of the scraper: start, reload on SIGHUP, stop.
#[test]
fn init_reload_on_sighup_and_stop() {
    // Stale markers are parsed by the process-wide workers, which other tests start and stop.
    let _state = PROCESS_STATE.lock();
    let address = metrics_server();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prometheus.yml");
    let write_config = |targets: &str| {
        let data = format!(
            "scrape_configs:\n- job_name: e2e\n  scrape_interval: 1s\n  basic_auth: {{username: u, password: hunter2}}\n  \
             static_configs:\n  - targets: [{targets}]\n"
        );
        std::fs::write(&path, data).unwrap();
    };
    write_config(&format!("'{address}'"));
    use vm_runtime::flagutil::AnyFlag;
    crate::flags::PROMSCRAPE_CONFIG_FILE.set(path.to_str().unwrap()).unwrap();

    let ups = Arc::new(Mutex::new(HashSet::new()));
    let scrapes = Arc::new(AtomicUsize::new(0));
    let (dst, count) = (Arc::clone(&ups), Arc::clone(&scrapes));
    crate::init(Arc::new(move |_, wr: &WriteRequest| {
        for ts in wr.timeseries() {
            let get = |name: &[u8]| ts.labels.iter().find(|l| *l.name == *name).map(|l| l.value.to_vec());
            if get(b"__name__").as_deref() == Some(b"up") && ts.samples[0].value == 1.0 {
                dst.lock().insert(get(b"instance").unwrap_or_default());
                count.fetch_add(1, Ordering::SeqCst);
            }
        }
    }));
    wait_for("the first target", || ups.lock().len() == 1);
    wait_for("the second scrape", || scrapes.load(Ordering::SeqCst) >= 2);
    let config_data = || {
        let mut data = Vec::new();
        crate::write_config_data(&mut data).unwrap();
        String::from_utf8(data).unwrap()
    };
    assert!(config_data().contains("job_name: e2e") && !config_data().contains("hunter2"));

    write_config(&format!("'{address}', 'localhost:{}'", address.rsplit(':').next().unwrap()));
    vm_runtime::procutil::self_sighup();
    wait_for("the added target", || ups.lock().len() == 2);
    wait_for("the new config data", || config_data().contains("localhost"));
    assert_eq!(crate::pending_scrape_configs(), 0);
    crate::stop();
}

/// The default path: gzip is asked for once and decompressed during processing.
#[test]
fn gzipped_response_is_scraped() {
    let _state = PROCESS_STATE.lock();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            let seen = Arc::clone(&seen);
            std::thread::spawn(move || {
                let mut buf = [0; 4096];
                while let Ok(n @ 1..) = conn.read(&mut buf) {
                    seen.lock().push(String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase());
                    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
                    gz.write_all(b"foo 1\n").unwrap();
                    let body = gz.finish().unwrap();
                    let head =
                        format!("HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n", body.len());
                    if conn.write_all(head.as_bytes()).and_then(|()| conn.write_all(&body)).is_err() {
                        break;
                    }
                }
            });
        }
    });
    let pushed = Arc::new(Pushed::default());
    let group = ScraperGroup::new("gzipped", record(&pushed), Arc::new(AtomicBool::new(false)));
    group.update(&static_config(&address, 1, "").get_static_scrape_work());
    wait_for("the gzipped sample", || !pushed.up.lock().is_empty());
    group.stop();
    let request = requests.lock()[0].clone();
    assert_eq!(request.matches("accept-encoding: gzip\r\n").count(), 1, "{request}");
}
