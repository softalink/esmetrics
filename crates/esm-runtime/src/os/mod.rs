//! What differs between the operating systems. Everything else uses these functions, whose arguments and results
//! are the same everywhere. Files are the subject of `esm_fs`.
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;

/// The local time zone at some time.
#[derive(Clone, Debug, PartialEq)]
pub struct LocalZone {
    /// Seconds east of UTC.
    pub offset: i64,
    /// The abbreviation, e.g. `CET`.
    pub name: String,
    pub is_dst: bool,
}

/// Whether the peer has closed the connection or the connection is broken, according to the result of [`poll`].
///
/// This needs [`HANGUP_EVENTS`] among the polled events.
pub fn has_hung_up(p: &PollFd) -> bool {
    p.revents & (HANGUP_EVENTS | POLLHUP | POLLERR) != 0
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::*;

    const LONG: Duration = Duration::from_secs(10);

    #[cfg(unix)]
    fn fd(s: &impl std::os::fd::AsRawFd) -> RawFd {
        s.as_raw_fd()
    }
    #[cfg(windows)]
    fn fd(s: &impl std::os::windows::io::AsRawSocket) -> RawFd {
        s.as_raw_socket() as RawFd
    }

    fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (client, l.accept().unwrap().0)
    }

    fn poll_one(fd: RawFd, events: i16, timeout: Duration) -> PollFd {
        let mut fds = [PollFd { fd, events, revents: 0 }, PollFd { fd: NO_FD, events: POLLIN, revents: 0 }];
        let n = poll(&mut fds, Some(timeout)).unwrap();
        assert_eq!(n, usize::from(fds[0].revents != 0));
        fds[0]
    }

    #[test]
    fn polls_for_data_and_hang_ups() {
        let (ours, mut theirs) = pair();
        assert_eq!(poll_one(fd(&ours), POLLIN | HANGUP_EVENTS, Duration::ZERO).revents, 0);
        let writable = poll_one(fd(&ours), POLLIN | POLLOUT, LONG).revents;
        assert!(writable & POLLOUT != 0 && writable & POLLIN == 0, "{writable:#x}");
        theirs.write_all(b"x").unwrap();
        let p = poll_one(fd(&ours), POLLIN | HANGUP_EVENTS, LONG);
        assert!(p.revents & POLLIN != 0 && !has_hung_up(&p), "{:#x}", p.revents);
        // Pending data doesn't hide the hang-up.
        drop(theirs);
        let start = Instant::now();
        let p = loop {
            let p = poll_one(fd(&ours), HANGUP_EVENTS, LONG);
            if p.revents != 0 || start.elapsed() > LONG {
                break p;
            }
        };
        assert!(has_hung_up(&p), "{:#x}", p.revents);
    }

    /// Runs `block` on a thread, then `wake`, and checks that `block` ends soon.
    fn is_woken<T: Send + 'static>(block: impl FnOnce() -> T + Send + 'static, wake: impl FnOnce()) -> T {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || tx.send(block()));
        std::thread::sleep(Duration::from_millis(200));
        wake();
        rx.recv_timeout(LONG).expect("the thread must be woken")
    }

    #[test]
    fn shutdown_wakes_a_reader() {
        let (ours, _theirs) = pair();
        let mut reader = ours.try_clone().unwrap();
        let result = is_woken(move || reader.read(&mut [0; 10]), || shutdown_fd(fd(&ours)));
        assert!(!matches!(result, Ok(1..)), "{result:?}");
        // The later reads don't block either.
        assert!(!matches!((&ours).read(&mut [0; 10]), Ok(1..)));
    }

    /// Whoever polls must learn otherwise that the connection was shut down by this process.
    #[cfg(windows)]
    #[test]
    fn a_later_poll_does_not_see_a_local_shutdown() {
        let (ours, _theirs) = pair();
        shutdown_fd(fd(&ours));
        assert_eq!(poll_one(fd(&ours), POLLIN | HANGUP_EVENTS, Duration::from_millis(300)).revents, 0);
    }

    #[test]
    fn shutdown_write_ends_the_stream_of_the_peer_only() {
        let (mut ours, mut theirs) = pair();
        shutdown_write(fd(&ours));
        assert_eq!(theirs.read(&mut [0; 10]).unwrap(), 0);
        theirs.write_all(b"x").unwrap();
        assert_eq!(ours.read(&mut [0; 10]).unwrap(), 1);
    }

    #[test]
    fn shutdown_wakes_an_acceptor() {
        for addr in ["127.0.0.1:0", "0.0.0.0:0"] {
            let l = TcpListener::bind(addr).unwrap();
            let raw = fd(&l);
            // The first accept may return the connection which wakes it. The next one must not block.
            is_woken(move || (l.accept().is_ok() && l.accept().is_ok(), l).0, || shutdown_listener(raw));
        }
    }

    /// Winsock is said to add half a second to short timeouts.
    #[test]
    fn short_read_timeouts_are_kept() {
        let (mut ours, mut theirs) = pair();
        ours.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
        for _ in 0..3 {
            let start = Instant::now();
            assert!(ours.read(&mut [0]).is_err());
            assert!(start.elapsed() < Duration::from_millis(200), "{:?}", start.elapsed());
        }
        // The connection still works.
        theirs.write_all(b"x").unwrap();
        ours.set_read_timeout(None).unwrap();
        assert_eq!(ours.read(&mut [0; 2]).unwrap(), 1);
    }

    #[test]
    fn describes_the_host() {
        assert!(!hostname().unwrap().is_empty());
        assert!(!name_and_release().1.unwrap().is_empty());
        assert!(page_size().is_power_of_two());
        assert!(total_memory().unwrap() > 1 << 20);
        assert!(num_cpu() > 0);
        assert!(local_zone(1_700_000_000).is_some());
        let mut buf = [0; 64];
        fill_random(&mut buf).unwrap();
        assert_ne!(buf, [0; 64]);
    }
}
