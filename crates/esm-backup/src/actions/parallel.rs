//! Processing of parts by a bounded number of workers.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::Builder;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use crossbeam_channel::{RecvTimeoutError, bounded};
use parking_lot::Mutex;

use crate::Context;

const PROGRESS_INTERVAL: Duration = Duration::from_secs(10);

/// Calls `f` for all the `items` by `concurrency` workers. Stops at the first error and returns it.
///
/// No more items are started once `ctx` is canceled, and the result is an error then. `progress` gets the elapsed time every 10 seconds and at the end.
pub(super) fn run_parallel<T: Sync>(
    ctx: Option<&Context>,
    concurrency: usize,
    items: &[T],
    f: impl Fn(&T) -> Result<()> + Sync,
    progress: impl Fn(Duration),
) -> Result<()> {
    let start = Instant::now();
    let next = AtomicUsize::new(0);
    let is_stopped = AtomicBool::new(false);
    let first_error = Mutex::new(None);
    let fail = |e: anyhow::Error| {
        first_error.lock().get_or_insert(e);
        is_stopped.store(true, Ordering::Release);
    };
    let check = || ctx.map_or(Ok(()), Context::check);
    let work = || {
        while !is_stopped.load(Ordering::Acquire) {
            let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) else { return };
            if let Err(e) = check().and_then(|()| f(item)).and_then(|()| check()) {
                fail(e);
            }
        }
    };
    std::thread::scope(|s| {
        // Is disconnected when all the workers are done.
        let (running, done) = bounded::<()>(0);
        for i in 0..concurrency.max(1).min(items.len()) {
            let (running, work) = (running.clone(), &work);
            let worker = Builder::new().name("backup-worker".into()).spawn_scoped(s, move || {
                let _running = running;
                work();
            });
            // Fewer workers do the job too.
            if let Err(e) = worker
                && i == 0
            {
                fail(anyhow::Error::from(e).context("cannot start a worker"));
                break;
            }
        }
        drop(running);
        while done.recv_timeout(PROGRESS_INTERVAL) == Err(RecvTimeoutError::Timeout) {
            progress(start.elapsed());
        }
    });
    progress(start.elapsed());
    first_error.into_inner().map_or(Ok(()), Err)
}

/// Runs `background` in another thread while `foreground` runs in this one.
pub(super) fn run_both<A: Send, B>(
    background: impl FnOnce() -> A + Send,
    foreground: impl FnOnce() -> B,
) -> Result<(A, B)> {
    std::thread::scope(|s| {
        let other = Builder::new().name("backup-pipe".into()).spawn_scoped(s, background);
        let other = other.context("cannot start a thread")?;
        let b = foreground();
        match other.join() {
            Ok(a) => Ok((a, b)),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

#[cfg(test)]
mod tests {
    use anyhow::bail;

    use super::*;

    #[test]
    fn processes_all_items_and_stops_on_error() {
        let items: Vec<usize> = (0..100).collect();
        let sum = AtomicUsize::new(0);
        let add = |i: &usize| {
            sum.fetch_add(*i, Ordering::Relaxed);
            Ok(())
        };
        for concurrency in [0, 1, 7, 1000] {
            sum.store(0, Ordering::Relaxed);
            run_parallel(None, concurrency, &items, add, |_| {}).unwrap();
            assert_eq!(sum.load(Ordering::Relaxed), 4950);
        }
        run_parallel(None, 5, &[], add, |_| {}).unwrap();

        let calls = AtomicUsize::new(0);
        let result = run_parallel(
            None,
            1,
            &items,
            |i| {
                calls.fetch_add(1, Ordering::Relaxed);
                if *i == 3 { bail!("failed at {i}") } else { Ok(()) }
            },
            |_| {},
        );
        assert_eq!(result.unwrap_err().to_string(), "failed at 3");
        assert_eq!(calls.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn stops_on_cancel() {
        let ctx = Context::default();
        let cancel = |i: &i32| {
            assert!(*i < 2);
            if *i == 1 {
                ctx.cancel();
            }
            Ok(())
        };
        let result = run_parallel(Some(&ctx), 1, &[0, 1, 2], cancel, |_| {});
        assert_eq!(result.unwrap_err().to_string(), "context canceled");

        // Go fails too if the last items end after the cancel.
        let ctx = Context::default();
        let cancel = |_: &i32| {
            ctx.cancel();
            Ok(())
        };
        let result = run_parallel(Some(&ctx), 1, &[0], cancel, |_| {});
        assert_eq!(result.unwrap_err().to_string(), "context canceled");
    }
}
