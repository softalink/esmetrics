//! `conns_map.go`: the open connections of a server.
use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use esm_http::netutil::shutdown_fd;
use esm_runtime::gofmt::format_duration;
use esm_runtime::os::RawFd;
use esm_runtime::{clock, infof};
use parking_lot::Mutex;

#[derive(Default)]
struct Conns {
    by_id: HashMap<u64, (RawFd, SocketAddr)>,
    is_closed: bool,
}

/// The open connections of a server.
pub struct ConnsMap {
    client_name: &'static str,
    conns: Mutex<Conns>,
    next_id: AtomicU64,
}

/// Unregisters the connection when dropped. It must be dropped before the connection is closed.
pub struct ConnGuard {
    map: Arc<ConnsMap>,
    id: u64,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.map.conns.lock().by_id.remove(&self.id);
    }
}

impl ConnsMap {
    pub fn new(client_name: &'static str) -> Arc<Self> {
        Arc::new(Self { client_name, conns: Mutex::default(), next_id: AtomicU64::new(0) })
    }

    /// Registers the connection; `None` after [`ConnsMap::close_all`].
    ///
    /// The descriptor isn't duplicated, so this can't fail when descriptors run out.
    pub fn add(self: &Arc<Self>, fd: RawFd, peer: SocketAddr) -> Option<ConnGuard> {
        let mut conns = self.conns.lock();
        if conns.is_closed {
            return None;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        conns.by_id.insert(id, (fd, peer));
        Some(ConnGuard { map: Arc::clone(self), id })
    }

    fn close(&self, ids: &[u64]) {
        for id in ids {
            // The guard waits for this lock before the descriptor is closed, so it is still valid.
            let mut conns = self.conns.lock();
            let Some((fd, peer)) = conns.by_id.remove(id) else { continue };
            shutdown_fd(fd);
            drop(conns);
            infof!("closed {} connection {}", self.client_name, peer);
        }
    }

    /// Closes all connections, spreading the client IPs over `shutdown_duration`.
    pub fn close_all(&self, shutdown_duration: Duration) {
        let mut by_ip: BTreeMap<_, Vec<u64>> = BTreeMap::new();
        {
            let mut conns = self.conns.lock();
            conns.is_closed = true;
            for (id, (_, peer)) in &conns.by_id {
                by_ip.entry(peer.ip()).or_default().push(*id);
            }
        }
        if shutdown_duration.is_zero() || by_ip.len() < 2 {
            by_ip.values().for_each(|ids| self.close(ids));
            return;
        }
        let interval = shutdown_duration / (by_ip.len() as u32 - 1);
        let start = clock::monotonic_nanos();
        infof!(
            "closing {} {} connections with {}ms interval between them",
            by_ip.len(),
            self.client_name,
            interval.as_millis()
        );
        for (i, ids) in by_ip.values().enumerate() {
            if i > 0 {
                clock::sleep(interval);
            }
            self.close(ids);
        }
        let elapsed = Duration::from_nanos((clock::monotonic_nanos() - start).max(0) as u64);
        infof!("closed {} {} connections in {}", by_ip.len(), self.client_name, format_duration(elapsed));
    }
}
