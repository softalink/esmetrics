//! Cancellation like that of Go's `context` package, together with `lib/contextutil`.
use std::sync::{Arc, Weak};
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded, select};
use parking_lot::Mutex;

type Callback = Box<dyn FnOnce() + Send>;
type Hook = Arc<Mutex<Option<Callback>>>;

/// Can be canceled, which also cancels its children. Clones are the same context.
#[derive(Clone)]
pub struct Context(Arc<Inner>);

struct Inner {
    /// Keeps the parent reachable from its own parent.
    _parent: Option<Context>,
    done: Receiver<()>,
    state: Mutex<State>,
}

struct State {
    /// Dropped on cancellation, which disconnects `done`.
    open: Option<Sender<()>>,
    children: Vec<Weak<Inner>>,
    hooks: Vec<Hook>,
}

/// Removes the callback of [`Context::after_cancel`] on drop, waiting for it if it runs.
pub struct CancelHook {
    context: Context,
    hook: Hook,
}

impl Default for Context {
    fn default() -> Self {
        Self::with_parent(None)
    }
}

impl Context {
    fn with_parent(parent: Option<Context>) -> Self {
        let (open, done) = bounded(0);
        let state = State { open: Some(open), children: Vec::new(), hooks: Vec::new() };
        Context(Arc::new(Inner { _parent: parent, done, state: Mutex::new(state) }))
    }
}

impl std::fmt::Debug for Context {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Context").field("canceled", &self.is_canceled()).finish()
    }
}

impl Context {
    pub fn new() -> Self {
        Self::default()
    }

    /// `context.WithCancel`.
    #[must_use]
    pub fn child(&self) -> Context {
        let child = Context::with_parent(Some(self.clone()));
        let mut state = self.0.state.lock();
        if state.open.is_some() {
            state.children.retain(|c| c.strong_count() > 0);
            state.children.push(Arc::downgrade(&child.0));
        } else {
            drop(state);
            child.cancel();
        }
        child
    }

    pub fn cancel(&self) {
        let (children, hooks) = {
            let mut state = self.0.state.lock();
            state.open = None;
            (std::mem::take(&mut state.children), std::mem::take(&mut state.hooks))
        };
        for hook in hooks {
            let mut callback = hook.lock();
            if let Some(callback) = callback.take() {
                callback();
            }
        }
        for child in children.iter().filter_map(Weak::upgrade) {
            Context(child).cancel();
        }
    }

    pub fn is_canceled(&self) -> bool {
        self.0.state.lock().open.is_none()
    }

    /// Disconnects on cancellation, for `select!`.
    pub fn done(&self) -> &Receiver<()> {
        &self.0.done
    }

    /// Waits for the cancellation at most for `d`. Returns whether the context is canceled.
    pub fn wait_timeout(&self, d: Duration) -> bool {
        self.0.done.recv_timeout(d) == Err(RecvTimeoutError::Disconnected)
    }

    /// Calls `f` on cancellation, or at once if it has happened, unless the returned value is dropped before.
    #[must_use]
    pub fn after_cancel(&self, f: impl FnOnce() + Send + 'static) -> CancelHook {
        let hook: Hook = Arc::new(Mutex::new(None));
        let mut state = self.0.state.lock();
        if state.open.is_some() {
            *hook.lock() = Some(Box::new(f));
            state.hooks.push(Arc::clone(&hook));
        } else {
            drop(state);
            f();
        }
        CancelHook { context: self.clone(), hook }
    }
}

impl CancelHook {
    /// Whether the context is canceled.
    pub fn is_canceled(&self) -> bool {
        self.context.is_canceled()
    }
}

impl Drop for CancelHook {
    fn drop(&mut self) {
        self.context.0.state.lock().hooks.retain(|h| !Arc::ptr_eq(h, &self.hook));
        self.hook.lock().take();
    }
}

/// A context which is canceled once `stop` is closed.
pub fn new_stop_chan_context(stop: Receiver<()>) -> Context {
    let context = Context::new();
    if matches!(stop.try_recv(), Err(crossbeam_channel::TryRecvError::Disconnected)) {
        context.cancel();
        return context;
    }
    let watched = Arc::downgrade(&context.0);
    let done = context.done().clone();
    std::thread::spawn(move || {
        select! {
            recv(stop) -> _ => {}
            recv(done) -> _ => {}
        }
        if let Some(inner) = watched.upgrade() {
            Context(inner).cancel();
        }
    });
    context
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const LONG: Duration = Duration::from_secs(10);

    #[test]
    fn cancellation_reaches_children_and_hooks() {
        let parent = Context::new();
        let grandchild = parent.child().child();
        assert!(!parent.wait_timeout(Duration::ZERO));
        let kept = parent.child();
        let calls = Arc::new(AtomicUsize::new(0));
        let hook = |context: &Context| {
            let calls = Arc::clone(&calls);
            context.after_cancel(move || {
                calls.fetch_add(1, Ordering::Relaxed);
            })
        };
        let _kept_hook = hook(&kept);
        drop(hook(&kept));
        parent.cancel();
        assert!(kept.is_canceled() && kept.wait_timeout(LONG) && kept.child().is_canceled());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let _late = hook(&parent);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert!(grandchild.is_canceled());
    }

    #[test]
    fn stop_channel_cancels() {
        let (stop, rx) = bounded(0);
        let context = new_stop_chan_context(rx.clone());
        assert!(!context.is_canceled());
        drop(stop);
        assert!(context.wait_timeout(LONG));
        assert!(new_stop_chan_context(rx).is_canceled());
    }
}
