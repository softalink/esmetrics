//! Noticing that nobody waits for a result any more, like Go's canceled contexts.
use std::io;
use std::os::fd::RawFd;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, TryRecvError};

/// How often a wait checks the channel.
const CHECK_INTERVAL: Duration = Duration::from_millis(200);

/// Tells whether the client of a server request has hung up or a channel was disconnected.
///
/// The one of a request may be used only while the request is served.
#[derive(Clone, Debug, Default)]
pub struct Canceler {
    /// The connection of the client.
    pub(crate) client: Option<RawFd>,
    pub(crate) shutdown: Option<Receiver<()>>,
}

fn poll(fds: &mut [libc::pollfd], timeout: Duration) -> io::Result<()> {
    let millis = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
    // SAFETY: the pointer and length describe `fds`.
    let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, millis) };
    let err = io::Error::last_os_error();
    if n < 0 && err.kind() != io::ErrorKind::Interrupted { Err(err) } else { Ok(()) }
}

fn has_hung_up(p: &libc::pollfd) -> bool {
    p.revents & (libc::POLLRDHUP | libc::POLLHUP | libc::POLLERR) != 0
}

impl Canceler {
    /// Cancels once all the senders of `channel` are dropped.
    pub fn from_channel(channel: Receiver<()>) -> Self {
        Canceler { client: None, shutdown: Some(channel) }
    }

    pub fn is_canceled(&self) -> bool {
        if self.shutdown.as_ref().is_some_and(|c| c.try_recv() == Err(TryRecvError::Disconnected)) {
            return true;
        }
        let Some(fd) = self.client else { return false };
        let mut fds = [libc::pollfd { fd, events: libc::POLLRDHUP, revents: 0 }];
        poll(&mut fds, Duration::ZERO).is_ok() && has_hung_up(&fds[0])
    }

    /// Waits until one of `events` happens on `fd`, and returns what happened. Fails if it is
    /// canceled or `deadline` has passed.
    pub(crate) fn wait(&self, fd: RawFd, events: i16, deadline: Option<Instant>) -> io::Result<i16> {
        let client = self.client.unwrap_or(-1);
        loop {
            // The kernel skips negative descriptors.
            let mut fds = [
                libc::pollfd { fd, events, revents: 0 },
                libc::pollfd { fd: client, events: libc::POLLRDHUP, revents: 0 },
            ];
            let left = deadline.map_or(CHECK_INTERVAL, |d| d.saturating_duration_since(Instant::now()));
            // Rounded up, so that the last wait isn't a busy one.
            poll(&mut fds, left.min(CHECK_INTERVAL) + Duration::from_micros(999))?;
            if fds[0].revents != 0 {
                return Ok(fds[0].revents);
            }
            if has_hung_up(&fds[1]) || self.is_canceled() {
                return Err(io::Error::other("context canceled"));
            }
            if deadline.is_some_and(|d| d <= Instant::now()) {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "context deadline exceeded"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;

    use super::*;

    #[test]
    fn waits_for_events_deadline_client_and_channel() {
        let (backend, mut backend_peer) = UnixStream::pair().unwrap();
        let (client, client_peer) = UnixStream::pair().unwrap();
        let (tx, rx) = crossbeam_channel::bounded(0);
        let wait = |c: &Canceler, ms| {
            c.wait(backend.as_raw_fd(), libc::POLLIN, Some(Instant::now() + Duration::from_millis(ms)))
                .map_err(|e| e.to_string())
        };
        let canceler = Canceler { client: Some(client.as_raw_fd()), shutdown: Some(rx.clone()) };
        assert_eq!(wait(&canceler, 20), Err("context deadline exceeded".to_owned()));
        assert!(!canceler.is_canceled());

        drop(client_peer);
        assert!(canceler.is_canceled());
        assert_eq!(wait(&canceler, 10_000), Err("context canceled".to_owned()));

        let canceler = Canceler::from_channel(rx);
        assert!(!canceler.is_canceled());
        drop(tx);
        assert!(canceler.is_canceled());
        assert_eq!(wait(&canceler, 10_000), Err("context canceled".to_owned()));

        // Data comes first.
        backend_peer.write_all(b"x").unwrap();
        assert_eq!(wait(&canceler, 10_000), Ok(libc::POLLIN));
    }
}
