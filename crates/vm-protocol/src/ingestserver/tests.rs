use std::io::Write;

use parking_lot::Mutex;

use super::*;

fn collector() -> (Arc<Mutex<Vec<String>>>, InsertHandler) {
    let got = Arc::new(Mutex::new(Vec::new()));
    let dst = Arc::clone(&got);
    let handler: InsertHandler = Arc::new(move |r: &mut dyn Read| {
        let mut s = String::new();
        r.read_to_string(&mut s)?;
        dst.lock().push(s);
        Ok(())
    });
    (got, handler)
}

fn wait_for(got: &Mutex<Vec<String>>, n: usize) {
    for _ in 0..500 {
        if got.lock().len() >= n {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timeout");
}

#[test]
fn opentsdb_serves_telnet_http_and_udp() {
    let (got, telnet) = collector();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let dst = Arc::clone(&requests);
    let http: opentsdbhttp::HttpHandler = Arc::new(move |req| {
        let mut body = String::new();
        req.body.read_to_string(&mut body)?;
        dst.lock().push(format!("{} {body}", req.uri));
        Ok(())
    });
    let server = opentsdb::must_start("127.0.0.1:0", telnet, http);
    let addr = server.local_addr().unwrap();

    let mut c = TcpStream::connect(addr).unwrap();
    c.write_all(b"put foo 1 2\n").unwrap();
    drop(c);
    wait_for(&got, 1);

    let mut c = TcpStream::connect(addr).unwrap();
    c.write_all(b"POST /api/put HTTP/1.1\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
    let mut response = String::new();
    c.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 204"), "{response}");
    assert_eq!(*requests.lock(), ["/api/put {}"]);

    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    udp.send_to(b"put bar 1 2", addr).unwrap();
    wait_for(&got, 2);

    // An idle connection must not block the stop.
    let _idle = TcpStream::connect(addr).unwrap();
    server.must_stop();
    assert_eq!(*got.lock(), ["put foo 1 2\n", "put bar 1 2"]);
}
