//! `prometheusimport/request_handler_test.go`. It needs its own binary, since it sets flags and captures the log.
mod prometheusimport {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;

    use esm_http::httpserver::Request;
    use esm_protocol::protoparser::protoparserutil::{start_unmarshal_workers, stop_unmarshal_workers};
    use esm_runtime::{flagutil, logger};
    use esmagent::{prometheusimport, remotewrite};
    use parking_lot::Mutex;

    #[derive(Clone, Default)]
    struct Output(Arc<Mutex<Vec<u8>>>);

    impl Write for Output {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().write(buf)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Starts a server which responds with the status 204. Returns its URL.
    fn start_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                std::thread::spawn(move || {
                    let mut conn = conn.unwrap();
                    let mut buf = [0; 4096];
                    while conn.read(&mut buf).is_ok_and(|n| n > 0) {
                        if conn.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").is_err() {
                            break;
                        }
                    }
                });
            }
        });
        url
    }

    #[test]
    fn insert_handler() {
        let dir = tempfile::tempdir().unwrap();
        let tmp_data_path = dir.path().join("vmagent-remotewrite-data");
        flagutil::parse_args([
            format!("-remoteWrite.url={}", start_server()),
            format!("-remoteWrite.tmpDataPath={}", tmp_data_path.display()),
        ])
        .unwrap();
        logger::init();
        start_unmarshal_workers();
        remotewrite::init();
        let output = Output::default();
        logger::set_output_for_tests(Box::new(output.clone()));

        let mut req = Request::new("POST", "/insert/0/api/v1/import/prometheus")
            .unwrap()
            .with_body("{\"foo\":\"bar\"}\ngo_memstats_alloc_bytes_total 1".as_bytes().to_vec());
        prometheusimport::insert_handler(None, &mut req).unwrap();

        let logged = String::from_utf8_lossy(&output.0.lock()).into_owned();
        let expected_msg = "cannot unmarshal Prometheus line";
        assert!(logged.contains(expected_msg), "output {logged:?} should contain {expected_msg:?}");

        stop_unmarshal_workers();
        remotewrite::stop();
        logger::reset_output_for_tests();
    }
}
