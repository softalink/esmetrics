//! `vminsert` with test servers in place of `vmstorage`. Flags and the nodes are process-wide, so there is a single test.
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use esm_http::httpserver::{Request, ResponseWriter};
use esm_protocol::prompb::{Label, Sample, WriteRequest};
use esm_rpc::esinsertapi::{Api, Server};
use esm_runtime::metrics;
use esm_storage::storage::block::Block;
use esm_storage::storage::metric_name::MetricName;
use esm_storage::storage::tsid::Tsid;
use esm_storage::storage::{MetricRowRef, ReadOnlyError, metricsmetadata};
use parking_lot::Mutex;

/// Keeps what it receives.
#[derive(Default)]
struct Node {
    rows: Mutex<Vec<(String, i64, f64)>>,
    metadata: Mutex<Vec<metricsmetadata::Row>>,
    is_read_only: AtomicBool,
}

impl Api for Node {
    fn write_rows(&self, rows: &[MetricRowRef<'_>]) -> Result<()> {
        anyhow::ensure!(!self.is_read_only(), ReadOnlyError);
        let mut mn = MetricName::default();
        for row in rows {
            mn.unmarshal_raw(row.metric_name_raw)?;
            self.rows.lock().push((mn.to_string(), row.timestamp, row.value));
        }
        Ok(())
    }

    fn write_metadata(&self, rows: &[metricsmetadata::Row]) -> Result<()> {
        self.metadata.lock().extend_from_slice(rows);
        Ok(())
    }

    fn is_read_only(&self) -> bool {
        self.is_read_only.load(Ordering::SeqCst)
    }
}

fn start_node(node: &Arc<Node>) -> Server {
    Server::new("127.0.0.1:0", Duration::ZERO, "test", Arc::clone(node) as Arc<dyn Api>).unwrap()
}

/// A node which completes the handshake and answers every block with garbage.
fn start_hostile_node() -> String {
    let ln = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = ln.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for conn in ln.incoming() {
            std::thread::spawn(move || {
                let mut conn = conn.unwrap();
                let mut step = |read: usize, answer: &[u8]| {
                    conn.read_exact(&mut vec![0; read]).and_then(|()| conn.write_all(answer))
                };
                // The hello, whether the data is compressed, and the response to the same of the node.
                let handshake = [step(11, b"ok"), step(1, b"ok\0"), step(2, b"")];
                // A too big error message.
                if handshake.iter().all(Result::is_ok) && conn.read(&mut [0; 1 << 16]).is_ok() {
                    let _ = conn.write_all(&[0xff; 100]);
                }
            });
        }
    });
    addr
}

fn send(method: &str, target: &str, headers: &[(&str, &str)], body: impl Into<Vec<u8>>) -> (u16, String) {
    let mut w = ResponseWriter::recorder();
    let mut r = Request::new(method, target).unwrap();
    for (name, value) in headers {
        r = r.with_header(name, value);
    }
    let mut r = r.with_body(body.into());
    assert!(esinsert::request_handler(&mut w, &mut r), "{target} isn't handled");
    (w.status(), String::from_utf8_lossy(w.body()).into_owned())
}

fn eventually(what: &str, f: impl Fn() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < Duration::from_secs(30), "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn metric(prefix: &str) -> f64 {
    let mut page = String::new();
    metrics::write_prometheus(&mut page);
    let values = page.lines().filter(|l| l.starts_with(prefix)).filter_map(|l| l.rsplit(' ').next());
    values.map(|v| v.parse::<f64>().unwrap()).sum()
}

fn free_addr() -> String {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string()
}

/// A native export of one sample of the series `name`.
fn native_body(name: &str) -> Vec<u8> {
    let mut metric_name = Vec::new();
    MetricName { metric_group: name.as_bytes().to_vec(), ..MetricName::default() }
        .marshal_without_tenant(&mut metric_name);
    let mut block = Block::default();
    block.init(Tsid::default(), &[1000], &[7], 0, 64);
    let mut data = Vec::new();
    block.marshal_portable(&mut data);
    let mut body = Vec::new();
    esm_encoding::encoding::marshal_int64(&mut body, 1000);
    esm_encoding::encoding::marshal_int64(&mut body, 1000);
    for frame in [metric_name, data] {
        body.extend_from_slice(&(frame.len() as u32).to_be_bytes());
        body.extend_from_slice(&frame);
    }
    body
}

#[test]
fn insert() {
    let nodes = [Arc::new(Node::default()), Arc::new(Node::default())];
    let servers = nodes.each_ref().map(start_node);
    let clusternative = free_addr();
    let mut addrs = servers.iter().map(|s| s.local_addr().to_string()).collect::<Vec<_>>();
    // The rows of the hostile node go to the other ones.
    addrs.push(start_hostile_node());
    esm_runtime::flagutil::parse_args([
        format!("-storageNode={}", addrs.join(",")),
        format!("-clusternativeListenAddr={clusternative}"),
        "-clusternative.vminsertConnsShutdownDuration=0s".to_owned(),
        // The buffers of a request are as big as those of the nodes. The size must be limited then.
        "-maxConcurrentInserts=1".to_owned(),
        "-maxLabelsPerTimeseries=100000".to_owned(),
        "-maxLabelValueLen=65535".to_owned(),
    ])
    .unwrap();
    let layers = esinsert::Layers::start();
    let rows = || -> BTreeMap<String, f64> {
        nodes.iter().flat_map(|n| n.rows.lock().clone()).map(|(name, _, value)| (name, value)).collect()
    };

    // Tenants from the path, from headers and from labels.
    let text = "prometheus/api/v1/import/prometheus";
    assert_eq!(send("POST", &format!("/insert/1:2/{text}"), &[], "a{x=\"y\"} 1 1000\n").0, 204);
    assert_eq!(
        send("POST", &format!("/insert/{text}"), &[("AccountID", "3"), ("ProjectID", "4")], "a 2 1000\n").0,
        204
    );
    let body = "a{vm_account_id=\"5\",vm_project_id=\"6\"} 3 1000\na 4 1000\n# HELP a some help\n";
    assert_eq!(send("POST", &format!("/insert/multitenant/{text}"), &[], body).0, 204);
    // All the vmstorage nodes must get them, though one of three connections always fails.
    eventually("the rows must arrive", || rows().len() == 4);
    let want = [
        ("AccountID=0, ProjectID=0, a{}", 4.0),
        ("AccountID=1, ProjectID=2, a{x=\"y\"}", 1.0),
        ("AccountID=3, ProjectID=4, a{}", 2.0),
        ("AccountID=5, ProjectID=6, a{}", 3.0),
    ];
    assert_eq!(rows(), want.map(|(name, value)| (name.to_owned(), value)).into());
    for (path, want) in [
        ("/insert/1:x/influx/write", "auth error: cannot parse authToken \"1:x\": cannot parse projectID from \"x\""),
        ("/insert", "cannot parse path \"/insert\": cannot find {prefix} in \"/insert\""),
    ] {
        let (status, body) = send("POST", path, &[], "");
        assert!(status == 400 && body.contains(want), "{status} {body}");
    }
    let mut r = Request::new("GET", "/select/0/prometheus").unwrap();
    assert!(!esinsert::request_handler(&mut ResponseWriter::recorder(), &mut r));

    // Every row reaches a node, though the hostile one breaks its connections.
    let body: String = (0..30_000).map(|i| format!("many{{i=\"{i}\"}} {i} 1000\n")).collect();
    assert_eq!(send("POST", &format!("/insert/7/{text}"), &[], body).0, 204);
    eventually("all the rows must arrive", || rows().len() == 4 + 30_000);
    assert!(nodes.iter().all(|n| n.rows.lock().len() > 5000));

    // Go panics if a label value can't be marshaled, or if a series is bigger than the buffer of a node.
    let zabbix = format!(
        r#"{{"host":{{"host":"h","name":"n"}},"item_tags":[{{"tag":"t","value":"{}"}}],"itemid":1,"name":"z","clock":1,"ns":0,"value":1,"type":0}}"#,
        "v".repeat(70_000)
    );
    assert_eq!(send("POST", "/insert/8/zabbixconnector/api/v1/history", &[], zabbix).0, 200);
    let value = "x".repeat(65_000);
    let big: Vec<_> = (0..490).map(|i| Label::owned(format!("l{i}"), value.as_str())).collect();
    let mut wr = WriteRequest::default();
    for labels in [&[Label::new("__name__", "small")][..], &big, &[Label::new("__name__", "after")]] {
        wr.push_series(labels, &[Sample { value: 1.0, timestamp: 1000 }]);
    }
    let (mut raw, mut body) = (Vec::new(), Vec::new());
    wr.marshal_protobuf(&mut raw);
    esm_encoding::snappy::encode(&mut body, &raw);
    let (status, body) = send("POST", "/insert/8/prometheus/api/v1/write", &[("Content-Encoding", "snappy")], body);
    assert_eq!(status, 204, "{body}");
    eventually("the other rows must arrive", || rows().len() == 4 + 30_000 + 2);

    // The nodes have the rows of a native import when it returns. They process the received blocks in other threads, so this waits a bit, but
    // less than the 200 ms until the next periodic flush. Without the flush the chance to pass is below 1e-4.
    for i in 0..20 {
        let name = format!("native{i}");
        assert_eq!(send("POST", "/insert/10/prometheus/api/v1/import/native", &[], native_body(&name)).0, 204);
        let series = format!("AccountID=10, ProjectID=0, {name}{{}}");
        let deadline = Instant::now() + Duration::from_millis(100);
        while !rows().contains_key(&series) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(rows().get(&series), Some(&7.0), "{name}");
    }

    // Garbage from other vminsert nodes.
    for garbage in [&b"garbage"[..], b"vminsert.02", b"vminsert.03\x02", &[0xff; 1000]] {
        let mut conn = TcpStream::connect(&clusternative).unwrap();
        conn.write_all(garbage).unwrap();
        conn.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let _ = conn.read(&mut [0; 100]);
    }

    // The rows of a node in read-only mode go to the other one.
    nodes[0].is_read_only.store(true, Ordering::SeqCst);
    let before = nodes[0].rows.lock().len();
    let body: String = (0..1000).map(|i| format!("ro{{i=\"{i}\"}} {i} 1000\n")).collect();
    assert_eq!(send("POST", &format!("/insert/9/{text}"), &[], body).0, 204);
    eventually("the rows must arrive", || rows().len() == 4 + 30_000 + 2 + 20 + 1000);
    assert_eq!(nodes[0].rows.lock().len(), before);
    assert_eq!(metric("vm_rpc_vmstorage_is_read_only"), 1.0);

    let metadata: Vec<_> = nodes.iter().flat_map(|n| n.metadata.lock().clone()).collect();
    assert!(metadata.iter().any(|m| m.metric_family_name == b"a" && m.help == b"some help"), "{metadata:?}");
    assert_eq!(metric("vm_tenant_inserted_rows_total{type=\"prometheus\",accountID=\"5\",projectID=\"6\"}"), 1.0);

    // The buffered rows are sent before the stop.
    assert_eq!(send("POST", &format!("/insert/9/{text}"), &[], "last 1 1000\n").0, 204);
    layers.stop();
    eventually("the last row must arrive", || rows().len() == 4 + 30_000 + 2 + 20 + 1000 + 1);
    servers.into_iter().for_each(Server::must_stop);
}
