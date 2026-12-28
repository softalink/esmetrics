//! The binary with a fake `vmstorage`: it must neither crash because of invalid responses nor mix up the data of tenants.
//!
//! `VMSELECT_PATH` may name another binary, such as a release build, where panics abort the process.
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use vm_encoding::encoding::marshal_bytes;
use vm_http::handshake::{self, BufferedConn, Conn as _, SocketConn, read_full};
use vm_runtime::clock;
use vm_storage::storage::block::Block;
use vm_storage::storage::index_key::marshal_tag_value;
use vm_storage::storage::metric_name::marshal_metric_name_raw;
use vm_storage::storage::metricsmetadata;
use vm_storage::storage::tsid::Tsid;
use vm_storage::tenant::Tenant;
use xxhash_rust::xxh64::xxh64;

fn sized(data: &[u8]) -> Vec<u8> {
    [&(data.len() as u64).to_be_bytes()[..], data].concat()
}

fn sized_all(items: &[&[u8]]) -> Vec<u8> {
    items.iter().flat_map(|item| sized(item)).collect()
}

fn numbers(numbers: &[u64]) -> Vec<u8> {
    numbers.iter().flat_map(|n| n.to_be_bytes()).collect()
}

fn read_n(mut bc: &BufferedConn, n: usize) -> io::Result<Vec<u8>> {
    let mut data = vec![0; n];
    read_full(&mut bc, &mut data).map_err(|(_, e)| e)?;
    Ok(data)
}

fn read_size(bc: &BufferedConn) -> io::Result<usize> {
    Ok(u64::from_be_bytes(read_n(bc, 8)?.try_into().unwrap()) as usize)
}

fn read_sized(bc: &BufferedConn) -> io::Result<Vec<u8>> {
    read_n(bc, read_size(bc)?)
}

/// Reads the arguments: `s` stands for bytes with their size, `o` for an optional tenant, `r` for rows with a name and a timestamp each,
/// and digits for the number of bytes.
fn read_args(bc: &BufferedConn, format: &str) -> io::Result<Vec<Vec<u8>>> {
    let read = |c: char| match c {
        's' => read_sized(bc),
        'o' if read_n(bc, 1)? == [0] => Ok(Vec::new()),
        'o' => read_n(bc, 8),
        'r' => {
            let rows = (0..read_size(bc)?).map(|_| Ok([sized(&read_sized(bc)?), read_n(bc, 8)?].concat()));
            Ok(rows.collect::<io::Result<Vec<_>>>()?.concat())
        }
        n => read_n(bc, n.to_digit(10).unwrap() as usize),
    };
    format.chars().map(read).collect()
}

/// The timestamps of the samples, which are old enough for the cache of results. They stay the same when the next minute begins.
fn timestamps() -> Vec<i64> {
    static END: LazyLock<i64> = LazyLock::new(|| clock::now_millis() / 60_000 * 60_000 - 3_600_000);
    let end = *END;
    (0..10).map(|i| end - (9 - i) * 60_000).collect()
}

fn metric_name(tenant: &[u8]) -> Vec<u8> {
    let mut name = tenant.to_vec();
    [&b"foo"[..], b"job", b"a"].iter().for_each(|part| marshal_tag_value(&mut name, part));
    name
}

/// A block with the ids of the tenant as the values.
fn metric_block(tenant: &[u8]) -> Vec<u8> {
    let id = |b: &[u8]| i64::from(u32::from_be_bytes(b.try_into().unwrap()));
    let value = id(&tenant[..4]) * 1000 + id(&tenant[4..8]);
    let mut block = Block::default();
    block.init(Tsid::default(), &timestamps(), &[value; 10], 0, 64);
    block.marshal_data(0, 0);
    let mut dst = Vec::new();
    marshal_bytes(&mut dst, &metric_name(tenant));
    block.marshal(&mut dst);
    dst
}

/// The functions with the formats of their arguments.
const FUNCTIONS: [(&str, &str); 13] = [
    ("search_v7", "s"),
    ("searchMetricNames_v3", "s"),
    ("labelNames_v5", "s4"),
    ("labelValues_v5", "ss4"),
    ("tagValueSuffixes_v4", "888ss14"),
    ("seriesCount_v4", "8"),
    ("tsdbStatus_v6", "ss4"),
    ("deleteSeries_v5", "s"),
    ("registerMetricNames_v3", "r"),
    ("tenants_v1", "88"),
    ("metricNamesUsageStats_v1", "o48s"),
    ("resetMetricNamesStats_v1", ""),
    ("searchMetadata_v1", "o4s"),
];

/// A valid response with an empty trace. `tenant` is the marshaled one.
fn response(function: &str, tenant: &[u8]) -> Vec<u8> {
    let top_entry = [numbers(&[1]), sized(b"foo"), numbers(&[2])].concat();
    let stats = [numbers(&[1]), sized(b"foo"), numbers(&[1, 2])].concat();
    let data = match function {
        "search_v7" => sized_all(&[&metric_block(tenant), b""]),
        "searchMetricNames_v3" => [numbers(&[1]), sized(&metric_name(tenant))].concat(),
        "labelNames_v5" => sized_all(&[b"__name__", b"job", b""]),
        "labelValues_v5" => sized_all(&[b"a", b"b", b""]),
        "tagValueSuffixes_v4" => [numbers(&[2]), sized(b"oo"), sized(b"o.")].concat(),
        "tsdbStatus_v6" => [numbers(&[1, 2]), top_entry.repeat(5), stats].concat(),
        "seriesCount_v4" | "deleteSeries_v5" => numbers(&[1]),
        "registerMetricNames_v3" => Vec::new(),
        "tenants_v1" => sized_all(&[b"1:0", b"1:2", b"3:4", b""]),
        "metricNamesUsageStats_v1" => [numbers(&[1, 2, 3, 4]), stats].concat(),
        "searchMetadata_v1" => {
            let row = metricsmetadata::Row { metric_family_name: b"foo".to_vec(), ..Default::default() };
            let mut data = Vec::new();
            row.marshal_to(&mut data).unwrap();
            [numbers(&[1]), sized(&data)].concat()
        }
        // It has no response except of the trace.
        "resetMetricNamesStats_v1" => return sized(b""),
        _ => panic!("unexpected call of {function}"),
    };
    // It starts with an empty error.
    [sized(b""), data, sized(b"")].concat()
}

/// A storage node which has the same series for every tenant.
#[derive(Default)]
struct Storage {
    searches: AtomicUsize,
    /// The responses sent instead of the valid ones. The connection is closed after them.
    broken: Mutex<HashMap<String, Vec<u8>>>,
    /// The rows of the calls of `registerMetricNames`.
    registered: Mutex<Vec<Vec<u8>>>,
}

impl Storage {
    fn start() -> (Arc<Self>, SocketAddr) {
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = ln.local_addr().unwrap();
        let storage = Arc::<Self>::default();
        let server = Arc::clone(&storage);
        std::thread::spawn(move || {
            for conn in ln.incoming() {
                let server = Arc::clone(&server);
                // The errors mean that the client has closed the connection.
                std::thread::spawn(move || server.serve(conn.unwrap()).is_ok());
            }
        });
        (storage, addr)
    }

    fn serve(&self, conn: TcpStream) -> io::Result<()> {
        conn.set_nodelay(true)?;
        let bc = handshake::vmselect_server(Arc::new(SocketConn::new(conn)), 0).map_err(io::Error::other)?;
        let send = |data: &[u8]| (&bc).write_all(data).and_then(|()| bc.flush());
        loop {
            let function = String::from_utf8(read_sized(&bc)?).unwrap();
            read_n(&bc, 5)?; // The flag for the trace, and the timeout.
            let Some((_, format)) = FUNCTIONS.iter().find(|(name, _)| *name == function) else {
                panic!("unexpected call of {function}");
            };
            let args = read_args(&bc, format)?;
            if function == "registerMetricNames_v3" {
                self.registered.lock().unwrap().push(args[0].clone());
            }
            if let Some(data) = self.broken.lock().unwrap().get(&function).cloned() {
                send(&data)?;
                bc.close();
                return Ok(());
            }
            // The tenant is the start of the query.
            let query =
                args.iter().zip(format.chars()).filter(|(_, c)| *c == 's').last().map(|(arg, _)| arg.as_slice());
            let tenant = query.filter(|q| q.len() >= 8).map_or(&[0; 8][..], |q| &q[..8]);
            self.searches.fetch_add(usize::from(function == "search_v7"), Ordering::Relaxed);
            send(&response(&function, tenant))?;
        }
    }

    fn set_broken(&self, function: &str, data: Option<Vec<u8>>) {
        let mut broken = self.broken.lock().unwrap();
        match data {
            Some(data) => broken.insert(function.to_owned(), data),
            None => broken.remove(function),
        };
    }

    fn take_searches(&self) -> usize {
        self.searches.swap(0, Ordering::Relaxed)
    }
}

/// An address for a listener of a node. Every test process has its own loopback address, and the ports are below those which the system
/// chooses. Binding a socket to find a free port isn't reliable: processes started by other tests inherit it until they execute their
/// binary, and anything can take the port after it is closed.
fn unused_addr() -> SocketAddr {
    static NEXT_PORT: AtomicU16 = AtomicU16::new(20_000);
    let [_, a, b, c] = std::process::id().to_be_bytes();
    (Ipv4Addr::new(127, a, b, c), NEXT_PORT.fetch_add(1, Ordering::Relaxed)).into()
}

struct Node {
    process: Child,
    http: SocketAddr,
    log: PathBuf,
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Node {
    fn start(dir: &std::path::Path, storage: SocketAddr, args: &[&str]) -> Self {
        let http = unused_addr();
        let binary = std::env::var("VMSELECT_PATH").unwrap_or_else(|_| env!("CARGO_BIN_EXE_vmselect").to_owned());
        let log = dir.join("log");
        let process = Command::new(binary)
            .args([format!("-storageNode={storage}"), format!("-httpListenAddr={http}")])
            .args([format!("-cacheDataPath={}", dir.join("cache").display()), "-loggerLevel=ERROR".to_owned()])
            .args(args)
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        let node = Self { process, http, log };
        for _ in 0..200 {
            if TcpStream::connect(http).is_ok() {
                return node;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the node doesn't start");
    }

    fn request(&self, method: &str, path: &str) -> String {
        let mut c = TcpStream::connect(self.http).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        write!(c, "{method} {path} HTTP/1.1\r\nHost: a\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").unwrap();
        let mut response = Vec::new();
        if let Err(e) = c.read_to_end(&mut response) {
            panic!("{path}: {e}; {}", String::from_utf8_lossy(&response));
        }
        String::from_utf8_lossy(&response).into_owned()
    }

    fn get(&self, path: &str) -> String {
        let response = self.request("GET", path);
        assert!(response.starts_with("HTTP/1.1 200"), "{path}: {response}");
        response
    }

    fn stop(mut self) {
        let pid = libc::pid_t::try_from(self.process.id()).unwrap();
        // SAFETY: the process is a child which hasn't been waited for, so the pid is valid.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGINT) }, 0);
        let status = self.process.wait().unwrap();
        assert!(status.success(), "{status}: {}", String::from_utf8_lossy(&std::fs::read(&self.log).unwrap()));
        // A panic of a thread doesn't stop a debug build.
        let log = String::from_utf8_lossy(&std::fs::read(&self.log).unwrap()).into_owned();
        let panics: Vec<_> = log.lines().filter(|l| l.contains("panicked") || l.contains("\tpanic\t")).collect();
        assert!(panics.is_empty(), "{panics:?}");
    }
}

/// The cached results of a tenant are neither visible to other tenants nor to queries over several ones.
#[test]
fn tenants_have_their_own_caches() {
    let dir = tempfile::tempdir().unwrap();
    let (storage, addr) = Storage::start();
    let node = Node::start(dir.path(), addr, &[]);
    let (start, end) = (timestamps()[0] / 1000, timestamps()[9] / 1000);
    let instant = format!("query?query=sum(sum_over_time(foo[5h]))&time={end}");
    let range = format!("query_range?query=sum(foo)&start={start}&end={end}&step=60");
    let check = |tenant: &str, query: &str, want: &str, want_searches: usize| {
        let got = node.get(&format!("/select/{tenant}/prometheus/api/v1/{query}"));
        assert!(got.contains(&format!("\"{want}\"]")), "{tenant} {query}: want {want}, got {got}");
        assert_eq!(storage.take_searches(), want_searches, "{tenant} {query}");
    };
    // The ids swap their places, and "1:2" differs from "multitenant" with only this tenant.
    for (tenant, value) in [("1:2", 1002), ("2:1", 2001), ("1", 1000), ("0:1", 1), ("0:1000", 1000)] {
        check(tenant, &range, &value.to_string(), 1);
        check(tenant, &range, &value.to_string(), 0);
        check(tenant, &instant, &(value * 10).to_string(), 1);
    }
    check("1:2", &range, "1002", 0);
    // The tenants are 1:0, 1:2 and 3:4.
    check("multitenant", &range, "5006", 3);
    check("multitenant", &range, "5006", 0);
    let only = |filter: &str| format!("{range}&extra_filters[]={{{filter}}}");
    check("multitenant", &only("vm_account_id=%221%22"), "2002", 2);
    check("multitenant", &only("vm_account_id=%221%22"), "2002", 0);
    check("multitenant", &only("vm_project_id=%222%22"), "1002", 1);
    check("multitenant", &only("vm_project_id=%224%22"), "3004", 1);
    check("multitenant", &range, "5006", 0);
    check("1:2", &range, "1002", 0);
    // The name of the label isn't special for a single tenant.
    check("1:2", &only("vm_account_id=%227%22"), "1002", 1);

    let reset = node.request("POST", "/internal/resetRollupResultCache");
    assert!(reset.starts_with("HTTP/1.1 200"), "{reset}");
    check("1:2", &range, "1002", 1);
    check("multitenant", &range, "5006", 3);
    node.stop();
}

/// Another `vmselect` registers names at `-clusternativeListenAddr`. Every storage node gets its own part of them, with the tenants.
#[test]
fn registers_metric_names_for_other_nodes() {
    const TIMEOUT_SECS: u32 = 20;
    let dir = tempfile::tempdir().unwrap();
    let storages = [Storage::start(), Storage::start()];
    let listen_addr = unused_addr();
    let args = [format!("-storageNode={}", storages[1].1), format!("-clusternativeListenAddr={listen_addr}")];
    let node = Node::start(dir.path(), storages[0].1, &args.each_ref().map(String::as_str));
    let conn = TcpStream::connect(listen_addr).unwrap();
    conn.set_nodelay(true).unwrap();
    let bc = handshake::vmselect_client(Arc::new(SocketConn::new(conn)), 0).unwrap();
    // Returns the error. The empty trace follows it.
    let register = |rows: &[(Vec<u8>, i64)]| {
        let mut request = sized(b"registerMetricNames_v3");
        request.push(0);
        request.extend(TIMEOUT_SECS.to_be_bytes());
        request.extend(numbers(&[rows.len() as u64]));
        rows.iter()
            .for_each(|(name, timestamp)| request.extend([sized(name), timestamp.to_be_bytes().to_vec()].concat()));
        (&bc).write_all(&request).unwrap();
        bc.flush().unwrap();
        let error = String::from_utf8(read_sized(&bc).unwrap()).unwrap();
        assert_eq!(read_sized(&bc).unwrap(), b"");
        error
    };
    let take = || storages.each_ref().map(|(storage, _)| std::mem::take(&mut *storage.registered.lock().unwrap()));

    let rows: Vec<_> = (0..20u32)
        .map(|i| {
            let mut name = Vec::new();
            let tenant = Tenant { account_id: i % 3, project_id: i };
            marshal_metric_name_raw(&mut name, tenant, [(&b"__name__"[..], format!("m{}", i / 2).as_bytes())]);
            (name, timestamps()[0] + i64::from(i))
        })
        .collect();
    assert_eq!(register(&rows), "");
    // The rows keep their order. The nodes are chosen like in Go.
    let want = [0, 1].map(|i| {
        let rows = rows.iter().filter(|(name, _)| xxh64(name, 0) % 2 == i);
        let rows: Vec<_> =
            rows.map(|(name, timestamp)| [sized(name), timestamp.to_be_bytes().to_vec()].concat()).collect();
        assert!(!rows.is_empty());
        vec![rows.concat()]
    });
    assert_eq!(take(), want);

    // Nodes without rows aren't called.
    assert_eq!(register(&[]), "");
    assert!(take().iter().all(Vec::is_empty));

    // An error of one of the nodes is an error of the whole request.
    storages[1].0.set_broken("registerMetricNames_v3", Some([sized(b"foo error"), sized(b"")].concat()));
    let error = register(&rows);
    assert!(
        error.contains("cannot register series on all the vmstorage nodes") && error.contains("foo error"),
        "{error}"
    );
    storages[1].0.set_broken("registerMetricNames_v3", None);
    assert_eq!(register(&rows), "");
    bc.close();
    node.stop();
}

/// The requests which call the function.
fn paths(function: &str) -> Vec<String> {
    let api = |path: &str| format!("GET /select/0/prometheus/api/v1/{path}");
    let now = clock::now_millis() / 1000;
    match function {
        "search_v7" => vec![
            api(&format!("query?query=foo[5h]&time={now}&nocache=1")),
            api("export?match[]=foo&reduce_mem_usage=1"),
            api("export/native?match[]=foo"),
            "GET /select/multitenant/prometheus/api/v1/export?match[]=foo".to_owned(),
        ],
        "searchMetricNames_v3" => {
            vec![api("series?match[]=foo"), "GET /select/multitenant/prometheus/api/v1/series?match[]=foo".to_owned()]
        }
        "labelNames_v5" => vec![api("labels")],
        "labelValues_v5" => vec![api("label/job/values")],
        "tagValueSuffixes_v4" => vec!["GET /select/0/graphite/metrics/find?query=f*".to_owned()],
        "seriesCount_v4" => vec![api("series/count")],
        "tsdbStatus_v6" => vec![api("status/tsdb")],
        "deleteSeries_v5" => {
            vec!["POST /delete/0/prometheus/api/v1/admin/tsdb/delete_series?match[]=foo".to_owned()]
        }
        // It is only called for other nodes, see `registers_metric_names_for_other_nodes`.
        "registerMetricNames_v3" => Vec::new(),
        "tenants_v1" => {
            vec!["GET /admin/tenants".to_owned(), "GET /select/multitenant/prometheus/api/v1/labels".to_owned()]
        }
        "metricNamesUsageStats_v1" => vec![api("status/metric_names_stats")],
        "resetMetricNamesStats_v1" => vec!["POST /admin/api/v1/admin/status/metric_names_stats/reset".to_owned()],
        "searchMetadata_v1" => vec![api("metadata")],
        _ => panic!("unexpected {function}"),
    }
}

fn check_broken_responses(node: &Node, storage: &Storage, function: &str) {
    let request = |request: &str| {
        let (method, path) = request.split_once(' ').unwrap();
        node.request(method, path)
    };
    let valid = response(function, &[0; 8]);
    let mut broken: Vec<Vec<u8>> = (0..valid.len()).map(|len| valid[..len].to_vec()).collect();
    for i in 0..valid.len() {
        for byte in [0, 1, 0x7f, 0xff, valid[i] ^ 0x80] {
            let mut data = valid.clone();
            data[i] = byte;
            broken.push(data);
        }
    }
    let paths = paths(function);
    for path in &paths {
        let is_ok = |response: &str| response.starts_with("HTTP/1.1 20");
        assert!(is_ok(&request(path)), "{path}: {}", request(path));
        for (i, data) in broken.iter().enumerate() {
            storage.set_broken(function, Some(data.clone()));
            let response = request(path);
            assert!(response.starts_with("HTTP/1.1 "), "{path}: {response}");
            // A cut response isn't a complete one. Exports have sent the status already.
            assert!(i >= valid.len() || !is_ok(&response) || path.contains("export"), "{path}: {i}: {response}");
        }
        storage.set_broken(function, Some([sized(b"foo error"), sized(b"")].concat()));
        assert!(request(path).contains("foo error") || path.contains("reset"), "{path}: {}", request(path));
        storage.set_broken(function, None);
        assert!(is_ok(&request(path)), "{path}: {}", request(path));
    }
}

#[test]
fn hostile_storage() {
    let dir = tempfile::tempdir().unwrap();
    let (storage, addr) = Storage::start();
    let node =
        Node::start(dir.path(), addr, &["-search.tenantCacheExpireDuration=0s", "-search.maxConcurrentRequests=64"]);
    // Multi-tenant requests call several functions, so only one of them is broken at once.
    for (function, _) in FUNCTIONS {
        check_broken_responses(&node, &storage, function);
    }
    node.stop();
}
