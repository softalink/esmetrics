//! A server must survive the OS refusing to create a connection thread.
//! This test lowers the limit of the whole process, so it has its own binary.
#![cfg(unix)]
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use esm_protocol::ingestserver::{InsertHandler, influx};
use esm_runtime::metrics::get_or_create_counter;
use parking_lot::Mutex;

/// Whether the server closed the connection within the timeout.
fn closed_by_server(addr: SocketAddr, data: &[u8]) -> bool {
    let mut c = TcpStream::connect(addr).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    // The server may close the connection before the data is written.
    let _ = c.write_all(data);
    let _ = c.shutdown(std::net::Shutdown::Write);
    !matches!(c.read(&mut [0]), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
}

#[test]
fn refused_thread_closes_the_connection() {
    let got = Arc::new(Mutex::new(Vec::new()));
    let dst = Arc::clone(&got);
    let handler: InsertHandler = Arc::new(move |r: &mut dyn Read| {
        let mut s = String::new();
        r.read_to_string(&mut s)?;
        dst.lock().push(s);
        Ok(())
    });
    let server = influx::must_start("127.0.0.1:0", false, handler);
    let addr = server.local_addr();
    assert!(closed_by_server(addr, b"before 1\n"));

    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: `limit` is a valid out pointer.
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NPROC, &mut limit) }, 0);
    // The user already runs more than one task, so no thread can be created. Root ignores this.
    let low = libc::rlimit { rlim_cur: 1, ..limit };
    // SAFETY: `low` is a valid limit.
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NPROC, &low) }, 0);
    let closed = closed_by_server(addr, b"refused 1\n");
    // SAFETY: restores the previous limit.
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NPROC, &limit) }, 0);
    assert!(closed, "the refused connection was left open");
    let refused = get_or_create_counter("vm_rejected_conns_total{reason=\"cannot_start_thread\"}");
    // The failed start of the thread closes the connection, and only then the server counts it.
    let deadline = Instant::now() + Duration::from_secs(5);
    while refused.get() == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(refused.get(), 1);

    assert!(closed_by_server(addr, b"after 1\n"), "the listener stopped accepting");
    server.must_stop();
    assert_eq!(got.lock().last().map(String::as_str), Some("after 1\n"));
}
