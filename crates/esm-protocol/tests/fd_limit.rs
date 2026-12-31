//! A server must keep accepting when it is nearly out of file descriptors.
//! This test lowers the limit of the whole process, so it has its own binary.
#![cfg(unix)]
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

use esm_protocol::ingestserver::{InsertHandler, influx};

#[test]
fn connections_need_one_descriptor() {
    let handled = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&handled);
    let handler: InsertHandler = Arc::new(move |r: &mut dyn Read| {
        if std::io::copy(r, &mut std::io::sink())? > 0 {
            count.fetch_add(1, SeqCst);
        }
        Ok(())
    });
    let server = influx::must_start("127.0.0.1:0", false, handler);
    let addr = server.local_addr();
    // The server threads open files while starting; wait until they are done.
    std::thread::sleep(Duration::from_millis(500));

    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: `limit` is a valid out pointer.
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) }, 0);
    let low = libc::rlimit { rlim_cur: 128, ..limit };
    // SAFETY: `low` is a valid limit.
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &low) }, 0);
    let mut fillers = Vec::new();
    while let Ok(f) = std::fs::File::open("/dev/null") {
        fillers.push(f);
    }
    // Leave one descriptor, for the client: the pending `accept` has already reserved its own.
    fillers.pop();
    let served = |addr| {
        let mut c = TcpStream::connect(addr).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        c.write_all(b"foo bar=1 1\n").unwrap();
        c.shutdown(std::net::Shutdown::Write).unwrap();
        // The server closes the connection after handling it.
        matches!(c.read(&mut [0]), Ok(0))
    };
    assert!(served(addr));
    assert_eq!(handled.load(SeqCst), 1, "no free descriptor left for a duplicate");
    fillers.clear();
    // SAFETY: restores the previous limit.
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) }, 0);
    assert!(served(addr), "the listener stopped accepting");
    assert_eq!(handled.load(SeqCst), 2);
    server.must_stop();
}
