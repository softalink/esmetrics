//! Cancellation of a backup or a restore, including the network requests in progress.
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, bounded};
use esm_http::netutil::shutdown_fd;
use esm_runtime::os::RawFd;
use parking_lot::Mutex;

/// Go's `context.Context` with a cancel function.
#[derive(Clone)]
pub struct Context(Arc<Inner>);

struct Inner {
    /// Its channel is disconnected on cancel.
    done: Receiver<()>,
    state: Mutex<State>,
}

struct State {
    /// `None` once canceled.
    cancel: Option<Sender<()>>,
    children: Vec<Weak<Inner>>,
    /// The open sockets by id. Each one is removed before it is closed.
    sockets: HashMap<u64, RawFd>,
    next_id: u64,
}

/// The error of an operation stopped by [`Context::cancel`].
#[derive(Debug)]
pub struct Canceled;

impl std::fmt::Display for Canceled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("context canceled")
    }
}

impl std::error::Error for Canceled {}

impl Default for Context {
    fn default() -> Self {
        let (tx, done) = bounded(0);
        let state = State { cancel: Some(tx), children: Vec::new(), sockets: HashMap::new(), next_id: 0 };
        Self(Arc::new(Inner { done, state: Mutex::new(state) }))
    }
}

impl Context {
    /// A context which is canceled together with `self`, but not the other way round.
    pub fn child(&self) -> Context {
        let child = Context::default();
        let mut state = self.0.state.lock();
        if state.cancel.is_none() {
            drop(state);
            child.cancel();
        } else {
            state.children.push(Arc::downgrade(&child.0));
        }
        child
    }

    /// Cancels the context and interrupts the requests which use it.
    pub fn cancel(&self) {
        let mut state = self.0.state.lock();
        state.cancel = None;
        state.sockets.values().for_each(|&fd| shutdown_fd(fd));
        let children = std::mem::take(&mut state.children);
        drop(state);
        children.iter().filter_map(Weak::upgrade).for_each(|c| Context(c).cancel());
    }

    pub fn is_canceled(&self) -> bool {
        self.0.state.lock().cancel.is_none()
    }

    /// An error if the context is canceled.
    pub fn check(&self) -> anyhow::Result<()> {
        if self.is_canceled() { Err(Canceled.into()) } else { Ok(()) }
    }

    /// Is disconnected on cancel.
    pub fn done(&self) -> &Receiver<()> {
        &self.0.done
    }

    /// Fails if the context is canceled during the sleep.
    pub fn sleep(&self, d: Duration) -> anyhow::Result<()> {
        let _ = self.0.done.recv_timeout(d);
        self.check()
    }

    /// Registers an open socket for being shut down on cancel; `None` if it is too late for this.
    pub(crate) fn add_socket(&self, fd: RawFd) -> Option<u64> {
        let mut state = self.0.state.lock();
        state.cancel.as_ref()?;
        state.next_id += 1;
        let id = state.next_id;
        state.sockets.insert(id, fd);
        Some(id)
    }

    /// Must be called before the socket is closed.
    pub(crate) fn remove_socket(&self, id: u64) {
        self.0.state.lock().sockets.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_reaches_children_only() {
        let parent = Context::default();
        let (a, b) = (parent.child(), parent.child());
        a.cancel();
        assert!(a.is_canceled() && !b.is_canceled() && !parent.is_canceled());
        parent.cancel();
        assert!(b.is_canceled() && parent.child().is_canceled());
        assert_eq!(b.sleep(Duration::from_secs(60)).unwrap_err().to_string(), "context canceled");
    }
}
