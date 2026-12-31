use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use esm_encoding::{snappy, zstd};
use esm_http::httpserver::{Request, ResponseWriter};
use esm_runtime::clock;
use esm_util::contextutil::Context;

use super::flags::{ADDR, IDLE_CONNECTION_TIMEOUT, MAX_IDLE_CONNECTIONS, RETRY_MIN_INTERVAL};
use super::*;
use crate::testutil::{TestServer, lock_globals};

/// Accepts remote write requests, and counts them and their series.
struct RwServer {
    server: TestServer,
    accepted: Arc<AtomicUsize>,
    batches: Arc<AtomicUsize>,
}

impl RwServer {
    fn new() -> RwServer {
        Self::with_faults(|_, _| false)
    }

    /// `fail` may answer a request with the given number instead.
    fn with_faults(fail: impl Fn(&mut ResponseWriter, usize) -> bool + Send + Sync + 'static) -> RwServer {
        let (accepted, batches) = (Arc::<AtomicUsize>::default(), Arc::<AtomicUsize>::default());
        let (rows, requests) = (Arc::clone(&accepted), Arc::clone(&batches));
        let server = TestServer::new(move |w, r| {
            if fail(w, requests.fetch_add(1, Ordering::SeqCst)) {
                return;
            }
            match count_series(r, true) {
                Ok(n) => {
                    rows.fetch_add(n, Ordering::SeqCst);
                    w.write_header(204);
                }
                Err(e) => {
                    w.write_header(400);
                    w.write_all(e.as_bytes()).unwrap();
                }
            }
        });
        RwServer { server, accepted, batches }
    }

    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }
}

/// The number of series of a valid request.
fn count_series(r: &mut Request, is_vm_protocol: bool) -> std::result::Result<usize, String> {
    let (encoding, version_header, version) = if is_vm_protocol {
        ("zstd", "X-VictoriaMetrics-Remote-Write-Version", "1")
    } else {
        ("snappy", "X-Prometheus-Remote-Write-Version", "0.1.0")
    };
    if r.method != "POST" {
        return Err(format!("bad method {}", r.method));
    }
    for (name, want) in
        [("Content-Encoding", encoding), ("Content-Type", "application/x-protobuf"), (version_header, version)]
    {
        if r.header(name) != want {
            return Err(format!("header read error: {name} is not {want} ({:?})", r.header(name)));
        }
    }
    let (mut data, mut plain) = (Vec::new(), Vec::new());
    r.body.read_to_end(&mut data).map_err(|e| format!("body read err: {e}"))?;
    let decoded =
        if is_vm_protocol { zstd::decompress(&mut plain, &data) } else { snappy::decode(&mut plain, &data, 0) };
    decoded.map_err(|e| format!("decode err: {e:#}"))?;
    let mut request = WriteRequest::default();
    request.unmarshal_protobuf(&plain).map_err(|e| format!("unmarshal err: {e:#}"))?;
    Ok(request.timeseries().len())
}

fn series(value: f64) -> TimeSeries {
    TimeSeries { labels: Vec::new(), samples: vec![Sample { value, timestamp: clock::now_secs() as i64 }] }
}

fn config(server: &RwServer) -> Config {
    Config { addr: server.server.url.clone(), ..Config::default() }
}

#[test]
fn client_push() {
    let _lock = lock_globals();
    let _flag = RETRY_MIN_INTERVAL.change(Duration::from_millis(10));
    let ctx = Context::new();
    let srv = RwServer::new();
    let client = Client::new(&ctx, Config { max_batch_size: 100, ..config(&srv) }).unwrap();

    // Sometimes responds with 5XX status code or just closes the connection.
    let faulty_srv = RwServer::with_faults(|w, i| match i % 6 {
        4 => {
            w.abort();
            true
        }
        5 => {
            w.write_header(500);
            w.write_all(b"server overloaded").unwrap();
            true
        }
        _ => false,
    });
    let faulty_client = Client::new(&ctx, Config { max_batch_size: 50, ..config(&faulty_srv) }).unwrap();

    const ROWS: usize = 10_000;
    for i in 0..ROWS {
        let s = series(i as f64 / ROWS as f64);
        client.push(s.clone()).unwrap();
        faulty_client.push(s).unwrap();
    }
    client.close().unwrap();
    faulty_client.close().unwrap();
    assert_eq!(srv.accepted(), ROWS);
    assert_eq!(faulty_srv.accepted(), ROWS);
}

#[test]
fn client_run_max_batch_size_during_shutdown() {
    const BATCH_SIZE: usize = 20;
    let _lock = lock_globals();
    let f = |pushes: usize, batches: usize| {
        let srv = RwServer::new();
        let config = Config {
            max_batch_size: BATCH_SIZE,
            // Set everything to 1 to simplify the calculation.
            concurrency: 1,
            max_queue_size: 1000,
            flush_interval: Duration::from_secs(60),
            ..config(&srv)
        };
        let client = Client::new(&Context::new(), config).unwrap();
        for _ in 0..pushes {
            let labels = vec![Label::new("__name__", "m")];
            client.push(TimeSeries { labels, samples: vec![Sample { value: 1.0, timestamp: 1000 }] }).unwrap();
        }
        // close the client so the rest ts will be flushed in `shutdown`
        client.close().unwrap();
        assert_eq!(srv.batches.load(Ordering::SeqCst), batches);
        assert_eq!(srv.accepted(), pushes);
    };

    // pushes % BATCH_SIZE == 0
    f(BATCH_SIZE * 40, 40);

    // pushes % BATCH_SIZE != 0
    f(BATCH_SIZE * 40 + 1, 40 + 1);
}

#[test]
fn client_double_close() {
    let _lock = lock_globals();
    let srv = RwServer::new();
    let client = Client::new(&Context::new(), config(&srv)).unwrap();
    client.close().unwrap();
    // Push after Close must return an error
    assert!(client.push(TimeSeries::default()).is_err());
    // the second Close must return an error instead of panic
    assert!(client.close().is_err());
}

/// Go has no test for the downgrade.
#[test]
fn client_falls_back_to_the_prometheus_protocol() {
    let _lock = lock_globals();
    let accepted = Arc::<AtomicUsize>::default();
    let rows = Arc::clone(&accepted);
    let srv = TestServer::new(move |w, r| match count_series(r, false) {
        Ok(n) => {
            rows.fetch_add(n, Ordering::SeqCst);
        }
        Err(_) => w.write_header(415),
    });
    let client = Client::new(&Context::new(), Config { addr: srv.url.clone(), ..Config::default() }).unwrap();
    for i in 0..10 {
        client.push(series(f64::from(i))).unwrap();
    }
    client.close().unwrap();
    assert_eq!(accepted.load(Ordering::SeqCst), 10);
}

/// The debug client must keep enough idle connections to `-remoteWrite.url`, since it writes every series in a
/// separate request.
#[test]
fn debug_client_idle_conns() {
    let _lock = lock_globals();
    let f = |max_idle: usize| {
        let _max_idle = MAX_IDLE_CONNECTIONS.change(max_idle as i64);
        let transport = debug_client::new_transport("http://localhost:8428").unwrap();
        assert_eq!(transport.max_idle_conns_per_host, max_idle);
        assert!(transport.max_idle_conns >= max_idle);
        assert_eq!(transport.idle_conn_timeout, IDLE_CONNECTION_TIMEOUT.get());
    };

    f(100);

    // the number of idle connections must be raised together with the total limit
    f(1000);
}

#[test]
fn debug_client_push() {
    let _lock = lock_globals();
    let srv = RwServer::new();
    let _flag = ADDR.change(srv.server.url.clone());
    let client = DebugClient::new().unwrap().unwrap();
    const ROWS: usize = 100;
    for i in 0..ROWS {
        client.push(series(i as f64)).unwrap();
    }
    client.close().unwrap();
    assert_eq!(srv.accepted(), ROWS);
}

#[test]
fn init() {
    let _lock = lock_globals();
    let _flag = ADDR.change("http://localhost:8428".to_owned());
    super::init(&Context::new()).unwrap().unwrap().close().unwrap();
}

/// Groups may write the results of the last evaluation between the cancellation of the context and the close.
#[test]
fn series_pushed_after_the_cancellation_are_written() {
    let srv = RwServer::new();
    let ctx = Context::new();
    let client = Client::new(&ctx, Config { concurrency: 2, ..config(&srv) }).unwrap();
    client.push(series(1.0)).unwrap();
    ctx.cancel();
    std::thread::sleep(Duration::from_millis(100));
    client.push(series(2.0)).unwrap();
    client.close().unwrap();
    assert_eq!(srv.accepted(), 2);
}

/// Without a close the threads end once the client is gone.
#[test]
fn dropped_client_stops_its_threads() {
    let srv = RwServer::new();
    let ctx = Context::new();
    let client = Client::new(&ctx, Config { concurrency: 1, ..config(&srv) }).unwrap();
    client.push(series(1.0)).unwrap();
    ctx.cancel();
    drop(client);
    let start = std::time::Instant::now();
    while srv.accepted() == 0 {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
}
