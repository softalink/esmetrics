//! The binary with hostile peers on its RPC ports: it must neither crash nor mix up the data of tenants.
//!
//! `VMSTORAGE_PATH` may name another binary, such as a release build, where panics abort the process.
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::Duration;

use vm_http::handshake::{self, BufferedConn, Conn, SocketConn, read_full};
use vm_rpc::vminsertapi::{METRIC_METADATA_RPC_CALL, METRIC_ROWS_RPC_CALL, send_rpc_request_to_conn};
use vm_runtime::clock;
use vm_storage::storage::metric_name::marshal_metric_name_raw;
use vm_storage::storage::{MetricBlock, SearchQuery, SearchTagFilter, TenantToken, marshal_metric_row};
use vm_storage::tenant::Tenant;

struct Node {
    process: Child,
    log: PathBuf,
    http: SocketAddr,
    vminsert: SocketAddr,
    vmselect: SocketAddr,
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn free_addr() -> SocketAddr {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap()
}

impl Node {
    fn start(dir: &Path) -> Self {
        let (http, vminsert, vmselect) = (free_addr(), free_addr(), free_addr());
        let log = dir.with_extension("log");
        let binary = std::env::var("VMSTORAGE_PATH").unwrap_or_else(|_| env!("CARGO_BIN_EXE_vmstorage").to_owned());
        let process = Command::new(binary)
            .arg(format!("-storageDataPath={}", dir.display()))
            .args([format!("-httpListenAddr={http}"), format!("-vminsertAddr={vminsert}")])
            .args([format!("-vmselectAddr={vmselect}"), "-loggerLevel=ERROR".to_owned()])
            .arg("-storage.vminsertConnsShutdownDuration=0s")
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        let node = Self { process, log, http, vminsert, vmselect };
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
        write!(c, "{method} {path} HTTP/1.1\r\nHost: a\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").unwrap();
        let mut response = String::new();
        c.read_to_string(&mut response).unwrap();
        response
    }

    fn flush(&self) {
        assert!(self.request("POST", "/internal/force_flush").starts_with("HTTP/1.1 200"));
    }

    fn insert_conn(&self) -> BufferedConn {
        handshake::vminsert_client(dial(self.vminsert), 0).unwrap()
    }

    fn select_conn(&self) -> BufferedConn {
        handshake::vmselect_client(dial(self.vmselect), 0).unwrap()
    }

    fn stop(mut self) {
        let pid = libc::pid_t::try_from(self.process.id()).unwrap();
        // SAFETY: the process is a child which hasn't been waited for, so the pid is valid.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGINT) }, 0);
        assert!(self.process.wait().unwrap().success());
        // A panic of a thread doesn't stop a debug build.
        let log = String::from_utf8_lossy(&std::fs::read(&self.log).unwrap()).into_owned();
        let panics: Vec<_> = log.lines().filter(|l| l.contains("panicked") || l.contains("	panic	")).collect();
        assert!(panics.is_empty(), "{panics:?}");
    }
}

fn dial(addr: SocketAddr) -> Arc<dyn Conn> {
    Arc::new(SocketConn::new(TcpStream::connect(addr).unwrap()))
}

fn sized(data: &[u8]) -> Vec<u8> {
    [&(data.len() as u64).to_be_bytes()[..], data].concat()
}

fn read_sized(mut bc: &BufferedConn) -> std::io::Result<Vec<u8>> {
    let mut size = [0; 8];
    read_full(&mut bc, &mut size).map_err(|(_, e)| e)?;
    let mut data = vec![0; u64::from_be_bytes(size) as usize];
    read_full(&mut bc, &mut data).map_err(|(_, e)| e)?;
    Ok(data)
}

/// The bytes of an RPC call with a timeout of 10 seconds and without a trace.
fn call(name: &str, args: &[u8]) -> Vec<u8> {
    [&sized(name.as_bytes())[..], &[0], &10u32.to_be_bytes(), args].concat()
}

fn send(mut bc: &BufferedConn, data: &[u8]) {
    bc.write_all(data).unwrap();
    bc.flush().unwrap();
}

fn raw_name(tenant: Tenant, name: &str) -> Vec<u8> {
    let mut dst = Vec::new();
    marshal_metric_name_raw(&mut dst, tenant, [(&b""[..], name.as_bytes()), (b"host", b"a")]);
    dst
}

fn marshaled_query(tenant: Tenant, value: &str, now: i64) -> Vec<u8> {
    let filter = SearchTagFilter { value: value.into(), is_regexp: true, ..Default::default() };
    let sq = SearchQuery::new(tenant, now - 60_000, now + 60_000, vec![vec![filter]], 0);
    let mut dst = Vec::new();
    TenantToken { account_id: tenant.account_id, project_id: tenant.project_id }.marshal(&mut dst);
    sq.marshal_without_tenant(&mut dst);
    dst
}

/// The metric names and values found for the tenant.
fn search(node: &Node, tenant: Tenant, now: i64) -> Vec<(Vec<u8>, i64)> {
    let bc = node.select_conn();
    send(&bc, &call("search_v7", &sized(&marshaled_query(tenant, ".*", now))));
    assert_eq!(read_sized(&bc).unwrap(), b"", "unexpected error");
    let mut found = Vec::new();
    loop {
        let data = read_sized(&bc).unwrap();
        if data.is_empty() {
            break;
        }
        let mut mb = MetricBlock::default();
        assert!(mb.unmarshal(&data).unwrap().is_empty());
        mb.block.unmarshal_data().unwrap();
        assert_eq!(mb.block.header().tsid.tenant, tenant);
        found.push((mb.metric_name, mb.block.rows().1[0]));
    }
    found.sort();
    found
}

const TENANTS: [Tenant; 3] = [
    Tenant { account_id: 0, project_id: 0 },
    Tenant { account_id: 0, project_id: 1 },
    Tenant { account_id: u32::MAX, project_id: u32::MAX },
];

fn check_tenants(node: &Node, now: i64) {
    for (i, tenant) in TENANTS.into_iter().enumerate() {
        let found = search(node, tenant, now);
        assert_eq!(found.len(), 1, "{tenant:?}: {found:?}");
        let (name, value) = &found[0];
        let prefix = [tenant.account_id.to_be_bytes(), tenant.project_id.to_be_bytes()].concat();
        assert!(name.starts_with(&prefix) && name[8..].starts_with(b"foo"), "{name:?}");
        assert_eq!(*value, i as i64 + 1);
    }
}

/// Raw names which aren't valid, and valid ones with unusual timestamps and values.
fn hostile_rows(now: i64) -> Vec<u8> {
    let tenant = TENANTS[1];
    let mut buf = Vec::new();
    let valid = raw_name(tenant, "foo");
    let names = (0..valid.len()).map(|n| valid[..n].to_vec()).chain([
        vec![0xff; 100],
        vec![0; 8],
        vec![0; 100],
        [&[0; 8][..], &[0xff, 0xff, 1]].concat(),
    ]);
    names.for_each(|name| marshal_metric_row(&mut buf, &name, now, 5.0));
    for timestamp in [i64::MIN, -1, 0, 1, i64::MAX] {
        marshal_metric_row(&mut buf, &valid, timestamp, 5.0);
    }
    marshal_metric_row(&mut buf, &valid, now, f64::from_bits(0x7ff8_0000_0000_0001));
    buf
}

/// Makes the call with arguments which are cut, or which have a changed byte.
fn send_broken_calls(node: &Node, rpc_name: &str, args: &[u8]) {
    let data = call(rpc_name, args);
    for i in 0..data.len() {
        let bc = node.select_conn();
        send(&bc, &data[..i]);
        bc.close();
    }
    // Changing the tenant or the operators of the filters of a deletion may delete valid series.
    let changed = if rpc_name == "deleteSeries_v5" { 0..8 } else { 0..args.len() };
    for i in changed {
        for byte in [0, 0x7f, 0xff] {
            let mut args = args.to_vec();
            args[i] = byte;
            let bc = node.select_conn();
            bc.set_read_deadline(Some(clock::monotonic_nanos() + 20_000_000)).unwrap();
            send(&bc, &call(rpc_name, &args));
            // Reads the response, if there is one.
            while bc.read(&mut [0; 4096]).is_ok_and(|n| n > 0) {}
            bc.close();
        }
    }
}

#[test]
fn hostile_peers() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let node = Node::start(&dir);
    let now = clock::now_millis();

    let bc = node.insert_conn();
    let mut rows = Vec::new();
    for (i, tenant) in TENANTS.into_iter().enumerate() {
        marshal_metric_row(&mut rows, &raw_name(tenant, "foo"), now, i as f64 + 1.0);
    }
    send_rpc_request_to_conn(&bc, METRIC_ROWS_RPC_CALL.versioned_name, &rows, 1).unwrap();
    // The invalid prefixes of a name give no additional series, or valid ones without some labels.
    let hostile = hostile_rows(now);
    send_rpc_request_to_conn(&bc, METRIC_METADATA_RPC_CALL.versioned_name, &hostile, 1).unwrap();
    node.flush();
    std::thread::sleep(Duration::from_millis(200));
    node.flush();
    check_tenants(&node, now);

    let query = sized(&marshaled_query(TENANTS[2], "nothing(a|b)*", now));
    let (tenant, limit) = ([0xff; 8], 10u32.to_be_bytes());
    let range = [(now - 60_000).to_be_bytes(), now.to_be_bytes()].concat();
    let name = sized(b"x");
    let calls: [(&str, Vec<u8>); 13] = [
        ("search_v7", query.clone()),
        ("searchMetricNames_v3", query.clone()),
        ("labelValues_v5", [&name[..], &query, &limit].concat()),
        ("tagValueSuffixes_v4", [&tenant[..], &range, &name, &name, b".", &limit].concat()),
        ("labelNames_v5", [&query[..], &limit].concat()),
        ("seriesCount_v4", tenant.to_vec()),
        ("tsdbStatus_v6", [&query[..], &name, &limit].concat()),
        ("deleteSeries_v5", query.clone()),
        (
            "registerMetricNames_v3",
            [&1u64.to_be_bytes()[..], &sized(&raw_name(TENANTS[2], "foo")), &range[..8]].concat(),
        ),
        ("tenants_v1", range.clone()),
        ("metricNamesUsageStats_v1", [&[1][..], &tenant, &limit, &range[..8], &name].concat()),
        ("resetMetricNamesStats_v1", Vec::new()),
        ("searchMetadata_v1", [&[1][..], &tenant, &limit, &name].concat()),
    ];
    std::thread::scope(|s| {
        for (rpc_name, args) in &calls {
            let node = &node;
            s.spawn(move || send_broken_calls(node, rpc_name, args));
        }
    });
    check_tenants(&node, now);

    // Rows with broken names follow the valid ones, so the series of the tenants aren't changed by them.
    let bc = node.insert_conn();
    send_rpc_request_to_conn(&bc, METRIC_ROWS_RPC_CALL.versioned_name, &hostile, 1).unwrap();
    node.flush();
    let found = search(&node, TENANTS[0], now);
    node.stop();

    // The acknowledged rows and the tenants are the same after a restart.
    let node = Node::start(&dir);
    assert_eq!(search(&node, TENANTS[0], now), found);
    assert_eq!(search(&node, TENANTS[2], now).len(), 1);
    node.stop();
}
