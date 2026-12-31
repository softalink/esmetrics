//! The server for `vminsert` with slow, broken and hostile clients. Without started workers the rows are processed by the
//! threads of the connections.
use std::io::Write;
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use esm_encoding::zstd;
use esm_http::handshake::{self, BufferedConn, Conn, SocketConn, read_full};
use esm_rpc::esinsertapi::{
    Api, METRIC_METADATA_RPC_CALL, METRIC_ROWS_RPC_CALL, RpcNotSupportedError, Server, send_rpc_request_to_conn,
    send_to_conn,
};
use esm_storage::storage::{MetricRowRef, marshal_metric_row, metricsmetadata};
use parking_lot::Mutex;

#[derive(Default)]
struct Rows {
    names: Mutex<Vec<Vec<u8>>>,
    metadata: Mutex<Vec<metricsmetadata::Row>>,
}

impl Api for Rows {
    fn write_rows(&self, rows: &[MetricRowRef<'_>]) -> Result<()> {
        if rows.iter().any(|r| r.metric_name_raw == b"fail") {
            bail!("cannot write rows");
        }
        self.names.lock().extend(rows.iter().map(|r| r.metric_name_raw.to_vec()));
        Ok(())
    }

    fn write_metadata(&self, rows: &[metricsmetadata::Row]) -> Result<()> {
        self.metadata.lock().extend_from_slice(rows);
        Ok(())
    }

    fn is_read_only(&self) -> bool {
        false
    }
}

fn start() -> (Arc<Rows>, Server) {
    let rows = Arc::new(Rows::default());
    let server = Server::new("127.0.0.1:0", Duration::ZERO, "vminsert", Arc::clone(&rows) as Arc<dyn Api>).unwrap();
    (rows, server)
}

fn dial(server: &Server) -> Arc<dyn Conn> {
    Arc::new(SocketConn::new(TcpStream::connect(server.local_addr()).unwrap()))
}

fn connect(server: &Server) -> BufferedConn {
    handshake::esinsert_client(dial(server), 0).unwrap()
}

fn block(names: &[&str]) -> Vec<u8> {
    let mut buf = Vec::new();
    names.iter().for_each(|name| marshal_metric_row(&mut buf, name.as_bytes(), 1, 2.0));
    buf
}

fn sized(data: &[u8]) -> Vec<u8> {
    [&(data.len() as u64).to_be_bytes()[..], data].concat()
}

fn send(mut bc: &BufferedConn, data: &[u8]) {
    bc.write_all(data).unwrap();
    bc.flush().unwrap();
}

/// Whether the server closes the connection, possibly after sending an error message.
fn is_closed(mut bc: &BufferedConn) -> bool {
    bc.set_read_deadline(Some(esm_runtime::clock::monotonic_nanos() + 5_000_000_000)).unwrap();
    let mut buf = [0; 1024];
    while let Ok(()) = read_full(&mut bc, &mut buf[..1]) {}
    let (_, err) = read_full(&mut bc, &mut buf[..1]).unwrap_err();
    err.kind() != std::io::ErrorKind::TimedOut
}

#[test]
fn legacy_connection_survives_idle_time() {
    let (rows, server) = start();
    let mut bc = handshake::vminsert_client_with_hello(dial(&server), "vminsert.02", 0).unwrap();
    bc.is_legacy = true;
    send_to_conn(&bc, &block(&["a"])).unwrap();
    // The write deadline of the first ack, which is 5 seconds, mustn't apply to reading the next block.
    std::thread::sleep(Duration::from_millis(5500));
    send_to_conn(&bc, &block(&["b"])).unwrap();
    // An empty block checks the health of the server.
    send_to_conn(&bc, &[]).unwrap();
    bc.close();
    server.must_stop();
    assert_eq!(*rows.names.lock(), [b"a".to_vec(), b"b".to_vec()]);
}

#[test]
fn metadata_and_errors_of_the_storage() {
    let (rows, server) = start();
    let bc = connect(&server);
    let row = metricsmetadata::Row {
        metric_family_name: b"foo".to_vec(),
        help: b"some help".to_vec(),
        account_id: 1,
        project_id: 2,
        metric_type: 3,
        ..Default::default()
    };
    let mut buf = Vec::new();
    row.marshal_to(&mut buf).unwrap();
    send_rpc_request_to_conn(&bc, METRIC_METADATA_RPC_CALL.versioned_name, &buf, 1).unwrap();
    // The rows are processed after the reply, so the client doesn't see this error.
    send_rpc_request_to_conn(&bc, METRIC_ROWS_RPC_CALL.versioned_name, &block(&["fail"]), 1).unwrap();
    send_rpc_request_to_conn(&bc, METRIC_ROWS_RPC_CALL.versioned_name, &block(&["ok"]), 1).unwrap();

    let err = send_rpc_request_to_conn(&bc, "writeRows_v999", &[], 1).unwrap_err();
    assert!(err.is::<RpcNotSupportedError>(), "{err:#}");
    assert!(is_closed(&bc));
    server.must_stop();
    assert_eq!(*rows.metadata.lock(), [row]);
    assert_eq!(*rows.names.lock(), [b"ok".to_vec()]);
}

#[test]
fn broken_input() {
    let (rows, server) = start();
    let rpc = |name: &str, block: &[u8]| [sized(name.as_bytes()), sized(block)].concat();
    let compressed = |data: &[u8]| {
        let mut dst = Vec::new();
        zstd::compress_level(&mut dst, data, 1);
        dst
    };
    let write_rows = METRIC_ROWS_RPC_CALL.versioned_name;
    let write_metadata = METRIC_METADATA_RPC_CALL.versioned_name;

    // The connection can't be used after these.
    let too_big = 101u64 * 1024 * 1024;
    for data in [
        sized(&[b'x'; 129]),
        u64::MAX.to_be_bytes().to_vec(),
        sized(b""),
        sized(&[0xff; 5]),
        [sized(write_rows.as_bytes()), too_big.to_be_bytes().to_vec()].concat(),
        [sized(write_metadata.as_bytes()), u64::MAX.to_be_bytes().to_vec()].concat(),
    ] {
        let bc = connect(&server);
        send(&bc, &data);
        assert!(is_closed(&bc), "{data:?}");
    }

    // The client breaks the connection in the middle of a message.
    let valid = rpc(write_rows, &compressed(&block(&["cut"])));
    for len in 0..valid.len() {
        let bc = connect(&server);
        send(&bc, &valid[..len]);
        bc.close();
    }

    // Broken blocks are logged and dropped, as in Go. A part of the rows before the broken one is dropped too.
    let bc = connect(&server);
    let valid_block = block(&["partial", "partial"]);
    let bomb = compressed(&vec![0; 101 * 1024 * 1024]);
    for block in [
        b"garbage".to_vec(),
        Vec::new(),
        compressed(&valid_block[..valid_block.len() - 1]),
        compressed(&[0xff; 100]),
        compressed(&[0x80; 100]),
        bomb,
    ] {
        for name in [write_rows, write_metadata] {
            send(&bc, &rpc(name, &block));
            let mut reply = [1; 8];
            read_full(&mut &bc, &mut reply).unwrap();
            assert_eq!(reply, [0; 8]);
        }
    }
    send_rpc_request_to_conn(&bc, write_rows, &block(&["last"]), 1).unwrap();
    server.must_stop();
    assert_eq!(*rows.names.lock(), [b"last".to_vec()]);
    assert!(rows.metadata.lock().is_empty());
}

#[test]
fn handshake_errors() {
    let (rows, server) = start();
    // A health check, a part of the hello, another protocol and a client for vmselect.
    for data in [&b""[..], b"vmin", b"GET / HTTP/1.1\r\n\r\n", b"vmselect.01"] {
        let mut c = TcpStream::connect(server.local_addr()).unwrap();
        c.write_all(data).unwrap();
    }
    send_rpc_request_to_conn(&connect(&server), METRIC_ROWS_RPC_CALL.versioned_name, &block(&["ok"]), 1).unwrap();
    server.must_stop();
    assert_eq!(*rows.names.lock(), [b"ok".to_vec()]);
}
