//! The threads evaluating the parts of a query in parallel.
//!
//! Go starts a goroutine per part. A thread costs much more, and a few small queries such as a
//! long `a or b or ...` chain could exhaust the threads of the server, so their number is
//! limited for the whole process. A part which gets no thread is evaluated by the caller.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use esm_runtime::panicf;
use parking_lot::Mutex;

/// The stack of a thread evaluating a part of a query. Only the used pages are committed.
/// It fits the deepest query the parser accepts, evaluated without any further thread.
pub(crate) const EVAL_STACK_SIZE: usize = 16 << 20;

/// The maximum number of threads started by all the queries together.
const MAX_EVAL_THREADS: usize = 1024;

static EVAL_THREADS: AtomicUsize = AtomicUsize::new(0);

/// The right to run one evaluation thread.
struct Permit;

impl Permit {
    /// Never waits, since the holders of the permits may be waiting for the caller.
    fn try_acquire() -> Option<Permit> {
        let mut n = EVAL_THREADS.load(Ordering::Relaxed);
        while n < MAX_EVAL_THREADS {
            match EVAL_THREADS.compare_exchange_weak(n, n + 1, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => return Some(Permit),
                Err(current) => n = current,
            }
        }
        None
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        EVAL_THREADS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A part of a query which is evaluated on its own thread or has been evaluated already.
pub(crate) enum EvalTask<'scope, T> {
    Spawned(thread::ScopedJoinHandle<'scope, Option<T>>),
    Done(T),
}

impl<T> EvalTask<'_, T> {
    pub(crate) fn join(self) -> T {
        match self {
            Self::Done(v) => v,
            Self::Spawned(handle) => match handle.join() {
                Ok(Some(v)) => v,
                Ok(None) => panicf!("BUG: a part of a query wasn't evaluated"),
                Err(panic) => std::panic::resume_unwind(panic),
            },
        }
    }
}

/// Evaluates `f` on a new thread of the given scope, or right away if there are too many
/// threads already or the thread cannot be started.
pub(crate) fn spawn_eval<'scope, T: Send + 'scope>(
    scope: &'scope thread::Scope<'scope, '_>,
    f: impl FnOnce() -> T + Send + 'scope,
) -> EvalTask<'scope, T> {
    match Permit::try_acquire() {
        Some(permit) => spawn_with_stack(scope, EVAL_STACK_SIZE, permit, f),
        None => EvalTask::Done(f()),
    }
}

fn spawn_with_stack<'scope, T: Send + 'scope>(
    scope: &'scope thread::Scope<'scope, '_>,
    stack_size: usize,
    permit: Permit,
    f: impl FnOnce() -> T + Send + 'scope,
) -> EvalTask<'scope, T> {
    // A failed spawn drops its closure, so `f` is shared with it to be run here then.
    let f = Arc::new(Mutex::new(Some(f)));
    let shared = Arc::clone(&f);
    let spawned = thread::Builder::new().stack_size(stack_size).spawn_scoped(scope, move || {
        let _permit = permit;
        let f = shared.lock().take();
        f.map(|f| f())
    });
    match spawned {
        Ok(handle) => EvalTask::Spawned(handle),
        Err(err) => {
            let Some(f) = f.lock().take() else {
                panicf!("BUG: the evaluation thread which didn't start took its task: {}", err);
            };
            EvalTask::Done(f())
        }
    }
}

#[cfg(test)]
pub(crate) fn with_no_eval_threads<T>(f: impl FnOnce() -> T) -> T {
    // Other tests running meanwhile are evaluated on fewer threads, with the same results.
    let permits: Vec<Permit> = std::iter::from_fn(Permit::try_acquire).collect();
    let rv = f();
    drop(permits);
    rv
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_is_evaluated_by_the_caller_if_the_thread_cannot_start() {
        thread::scope(|scope| {
            // Counted even over the limit, which other tests may have reached.
            EVAL_THREADS.fetch_add(1, Ordering::Relaxed);
            let permit = Permit;
            let caller = thread::current().id();
            let task = spawn_with_stack(scope, 1 << 60, permit, move || thread::current().id() == caller);
            assert!(matches!(task, EvalTask::Done(true)));
        });
    }
}
