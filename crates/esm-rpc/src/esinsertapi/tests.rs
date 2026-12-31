//! `server_test.go`.
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;
use esm_http::handshake::{self, Conn, SocketConn};
use esm_protocol::protoparser::protoparserutil::{start_unmarshal_workers, stop_unmarshal_workers};
use esm_storage::storage::{MetricRow, MetricRowRef, ReadOnlyError, marshal_metric_row, metricsmetadata};
use parking_lot::Mutex;

use super::*;

#[derive(Default)]
struct TestStorage {
    is_read_only: AtomicBool,
    parsed_rows: Mutex<Vec<MetricRow>>,
    parsed_metadata: Mutex<Vec<metricsmetadata::Row>>,
}

impl Api for TestStorage {
    fn write_rows(&self, rows: &[MetricRowRef<'_>]) -> Result<()> {
        self.parsed_rows.lock().extend(rows.iter().map(|r| r.to_row()));
        Ok(())
    }

    fn write_metadata(&self, rows: &[metricsmetadata::Row]) -> Result<()> {
        self.parsed_metadata.lock().extend_from_slice(rows);
        Ok(())
    }

    fn is_read_only(&self) -> bool {
        self.is_read_only.load(Ordering::SeqCst)
    }
}

fn dial(server: &Server) -> Result<Arc<dyn Conn>> {
    Ok(Arc::new(SocketConn::new(TcpStream::connect(server.local_addr())?)))
}

#[test]
fn protocol_migration() {
    let test_storage = Arc::new(TestStorage::default());
    let new_server = |name: &'static str, handshake: handshake::Func| {
        start_unmarshal_workers();
        let api = Arc::clone(&test_storage) as Arc<dyn Api>;
        Server::with_handshake("localhost:0", Duration::from_secs(1), name, api, handshake)
            .expect("cannot create server")
    };

    let row = |name: &str, timestamp: i64, value: f64| MetricRow { metric_name_raw: name.into(), timestamp, value };
    let expected_rows = [row("m1", 0, 0.0), row("m2", 1, 1.0), row("m3", 2, 2.0)];
    let mut rows_buf = Vec::new();
    for row in &expected_rows {
        marshal_metric_row(&mut rows_buf, &row.metric_name_raw, row.timestamp, row.value);
    }
    let assert_rows = |expected: &[MetricRow]| {
        // wait for unmarshal workers finish parsing and data ingestion
        stop_unmarshal_workers();
        let got = std::mem::take(&mut *test_storage.parsed_rows.lock());
        assert_eq!(got, expected, "unexpected ingested rows");
    };

    // test old storage and new client
    {
        let ts = new_server("vminsert-old", handshake::vminsert_server_with_legacy_hello);
        // client must fallback to the prev hello message
        let bc = handshake::vminsert_client_with_dialer(|| dial(&ts), 0).expect("cannot perform handshake with server");
        // write metrics via prev API - non rpc compatible
        send_to_conn(&bc, &rows_buf).expect("unexpected previous protocol write rows err");
        assert_rows(&expected_rows);
        ts.must_stop();
    }

    // test old client and new storage
    {
        let ts = new_server("vminsert-new", handshake::esinsert_server);
        let c = dial(&ts).expect("cannot dial to the server");
        let mut bc = handshake::vminsert_client_with_hello(c, "vminsert.02", 0)
            .expect("cannot perform handshake with vmstorage");
        bc.is_legacy = true;
        // send data in prev protocol version
        send_to_conn(&bc, &rows_buf).expect("unexpected write rows err");
        assert_rows(&expected_rows);
        ts.must_stop();
    }

    // new client and new storage
    {
        let ts = new_server("vminsert-both-new", handshake::esinsert_server);
        let bc = handshake::vminsert_client_with_dialer(|| dial(&ts), 0).expect("cannot perform handshake with server");
        send_rpc_request_to_conn(&bc, METRIC_ROWS_RPC_CALL.versioned_name, &rows_buf, 1)
            .expect("unexpected write rows err");
        assert_rows(&expected_rows);
        ts.must_stop();
    }

    // new server in ready-only mode
    {
        test_storage.is_read_only.store(true, Ordering::SeqCst);
        let ts = new_server("vminsert-read-only", handshake::esinsert_server);
        let bc = handshake::vminsert_client_with_dialer(|| dial(&ts), 0).expect("cannot perform handshake with server");
        let err = send_rpc_request_to_conn(&bc, METRIC_ROWS_RPC_CALL.versioned_name, &rows_buf, 1).err();
        assert!(err.is_some_and(|e| e.is::<ReadOnlyError>()));
        assert_rows(&[]);
        ts.must_stop();
    }
}

#[test]
fn error_messages_of_the_protocol() {
    // Nodes of other versions recognize the errors by these texts.
    assert_eq!(ReadOnlyError.to_string(), "storage node is read-only mode");
    assert_eq!(RpcNotSupportedError.to_string(), "rpcName is not supported by server");
}
