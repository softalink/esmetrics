use std::io::Write;
use std::net::TcpStream;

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
    let server = opentsdb::must_start("127.0.0.1:0", false, &telnet, http);
    let addr = server.local_addr();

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
    udp.send_to(b"put bar 1 2", server.udp_local_addr().unwrap()).unwrap();
    wait_for(&got, 2);

    // An idle connection must not block the stop.
    let _idle = TcpStream::connect(addr).unwrap();
    server.must_stop();
    assert_eq!(*got.lock(), ["put foo 1 2\n", "put bar 1 2"]);
}

#[test]
fn pending_conns_are_waited_for() {
    let got = Arc::new(Mutex::new(0));
    let dst = Arc::clone(&got);
    let (started, wait_started) = std::sync::mpsc::channel();
    let started = Mutex::new(started);
    let handler: InsertHandler = Arc::new(move |r: &mut dyn Read| {
        started.lock().send(())?;
        r.read_to_end(&mut Vec::new())?;
        std::thread::sleep(Duration::from_millis(50));
        *dst.lock() += 1;
        Ok(())
    });
    let server = graphite::must_start("127.0.0.1:0", false, handler);
    for n in 1..=3 {
        TcpStream::connect(server.local_addr()).unwrap().write_all(b"foo 1 2\n").unwrap();
        wait_started.recv_timeout(Duration::from_secs(10)).unwrap();
        crate::pending::wait(Duration::from_secs(10));
        assert_eq!(*got.lock(), n);
    }
    // A client which keeps its connection doesn't block for longer than the limit.
    let _idle = TcpStream::connect(server.local_addr()).unwrap();
    let start = std::time::Instant::now();
    crate::pending::wait(Duration::from_millis(50));
    assert!(start.elapsed() < Duration::from_secs(5));
    server.must_stop();
}

#[test]
fn proxy_protocol_header_is_consumed() {
    let (got, handler) = collector();
    let server = graphite::must_start("127.0.0.1:0", true, handler);
    let mut c = TcpStream::connect(server.local_addr()).unwrap();
    // Version 2, the PROXY command, TCP over IPv4, and 12 bytes of addresses.
    c.write_all(b"\r\n\r\n\x00\r\nQUIT\n\x21\x11\x00\x0c\x0a\x00\x00\x01\x0a\x00\x00\x02\x10\x00\x20\x00").unwrap();
    c.write_all(b"foo 1 2\n").unwrap();
    drop(c);
    wait_for(&got, 1);
    server.must_stop();
    assert_eq!(*got.lock(), ["foo 1 2\n"]);
}

#[test]
fn stop_waits_for_the_active_http_request() {
    let (started, wait_started) = std::sync::mpsc::channel();
    let started = parking_lot::Mutex::new(started);
    let http: opentsdbhttp::HttpHandler = Arc::new(move |_| {
        started.lock().send(())?;
        std::thread::sleep(Duration::from_millis(300));
        Ok(())
    });
    let server = opentsdbhttp::must_start("127.0.0.1:0", false, http);
    let mut idle = TcpStream::connect(server.local_addr()).unwrap();
    let mut c = TcpStream::connect(server.local_addr()).unwrap();
    c.write_all(b"POST /api/put HTTP/1.1\r\n\r\n").unwrap();
    wait_started.recv_timeout(Duration::from_secs(10)).unwrap();
    server.must_stop();
    let mut response = String::new();
    c.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 204"), "{response}");
    assert!(matches!(idle.read(&mut [0]), Ok(0) | Err(_)));
}
