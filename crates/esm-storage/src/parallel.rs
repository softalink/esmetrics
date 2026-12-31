//! Parallel processing of borrowed data by reused threads.
//!
//! Go starts a goroutine per day and per index for every search. Starting an OS thread is much more expensive than
//! a small search, so idle threads wait for the next search for some time.
use std::any::Any;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use esm_runtime::cgroup;
use parking_lot::{Condvar, Mutex};

/// How long an idle thread waits for work before exiting.
const IDLE_TIMEOUT: Duration = Duration::from_secs(5);

/// The limit on the number of threads.
static MAX_THREADS: LazyLock<usize> = LazyLock::new(|| 4 * cgroup::available_cpus());

/// A [`run`] call, which accepts helpers.
struct Job {
    /// It actually lives until the end of the [`run`] call. See SAFETY comments there.
    work: &'static (dyn Fn() + Sync),
    state: Mutex<JobState>,
    helper_finished: Condvar,
}

#[derive(Default)]
struct JobState {
    running_helpers: usize,
    panic: Option<Box<dyn Any + Send>>,
}

struct Threads {
    /// Jobs with the number of helpers they still accept.
    jobs: VecDeque<(Arc<Job>, usize)>,
    count: usize,
    idle: usize,
}

static THREADS: Mutex<Threads> = Mutex::new(Threads { jobs: VecDeque::new(), count: 0, idle: 0 });
static JOB_ADDED: Condvar = Condvar::new();

/// Calls `work` in the current thread and in up to `max_helpers` other threads concurrently.
///
/// `work` must return when there is nothing left to do. The number of helpers depends on the number of
/// free threads, and there may be none of them. So `work` mustn't wait for something done by its other calls.
///
/// Returns when all the calls are finished. Nested calls are allowed. Panics are propagated to the caller.
pub(crate) fn run(max_helpers: usize, work: impl Fn() + Sync) {
    if max_helpers == 0 {
        return work();
    }
    let borrowed: &(dyn Fn() + Sync) = &work;
    // SAFETY: only the lifetime is changed. Helpers call `work` only between registering themselves
    // in `running_helpers` and unregistering. They are registered under the lock for the list of jobs, while the job
    // is in the list. `JobGuard` removes the job from the list and then waits until there are no registered helpers.
    // It is dropped before `work` on all the paths including panics, and it isn't leaked.
    let work_static = unsafe { std::mem::transmute::<&(dyn Fn() + Sync), &'static (dyn Fn() + Sync)>(borrowed) };
    let job = Arc::new(Job { work: work_static, state: Mutex::default(), helper_finished: Condvar::new() });
    let guard = JobGuard(&job);
    let mut threads = THREADS.lock();
    threads.jobs.push_back((Arc::clone(&job), max_helpers));
    wake_thread(threads);
    work();
    drop(guard);
    let panic = job.state.lock().panic.take();
    if let Some(panic) = panic {
        resume_unwind(panic);
    }
}

/// Stops accepting helpers and waits for the running ones on drop.
struct JobGuard<'a>(&'a Arc<Job>);

impl Drop for JobGuard<'_> {
    fn drop(&mut self) {
        THREADS.lock().jobs.retain(|(job, _)| !Arc::ptr_eq(job, self.0));
        let mut state = self.0.state.lock();
        while state.running_helpers > 0 {
            self.0.helper_finished.wait(&mut state);
        }
    }
}

/// Makes a thread take the next job.
///
/// Threads wake each other one by one, so small jobs are finished before waking up needless threads.
fn wake_thread(mut threads: parking_lot::MutexGuard<'_, Threads>) {
    if threads.idle > 0 {
        drop(threads);
        JOB_ADDED.notify_one();
    } else if threads.count < *MAX_THREADS {
        threads.count += 1;
        drop(threads);
        if std::thread::Builder::new().spawn(run_thread).is_err() {
            // The callers do all the work themselves.
            THREADS.lock().count -= 1;
        }
    }
}

fn run_thread() {
    let mut threads = THREADS.lock();
    loop {
        while let Some((job, helpers)) = threads.jobs.pop_front() {
            job.state.lock().running_helpers += 1;
            if helpers > 1 {
                threads.jobs.push_back((Arc::clone(&job), helpers - 1));
            }
            if threads.jobs.is_empty() {
                drop(threads);
            } else {
                wake_thread(threads);
            }
            // The caller handles the panic, so the state is never observed after it.
            let result = catch_unwind(AssertUnwindSafe(job.work));
            let mut state = job.state.lock();
            if let Err(panic) = result {
                state.panic = Some(panic);
            }
            // The work mustn't be used after this.
            state.running_helpers -= 1;
            drop(state);
            job.helper_finished.notify_one();
            threads = THREADS.lock();
        }
        threads.idle += 1;
        let is_timed_out = JOB_ADDED.wait_for(&mut threads, IDLE_TIMEOUT).timed_out();
        threads.idle -= 1;
        if is_timed_out && threads.jobs.is_empty() {
            threads.count -= 1;
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// Processes `items_count` items with [`run`], and returns the number of processed ones.
    fn process(items_count: usize, f: impl Fn(usize) + Sync) -> usize {
        let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
        run(7, || {
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= items_count {
                    return;
                }
                f(i);
                done.fetch_add(1, Ordering::Relaxed);
            }
        });
        done.into_inner()
    }

    #[test]
    fn nested_concurrent_calls_do_all_the_work() {
        std::thread::scope(|s| {
            for _ in 0..16 {
                s.spawn(|| {
                    for _ in 0..30 {
                        let done = AtomicUsize::new(0);
                        process(5, |i| {
                            done.fetch_add(process(i * 10, |_| std::thread::yield_now()), Ordering::Relaxed);
                        });
                        assert_eq!(done.into_inner(), 100);
                    }
                });
            }
        });
        assert!(THREADS.lock().count <= *MAX_THREADS);
    }

    #[test]
    fn work_is_done_by_multiple_threads() {
        let ids = Mutex::new(HashSet::new());
        // Threads may be occupied by other tests for some time.
        for _ in 0..1000 {
            process(20, |_| {
                ids.lock().insert(std::thread::current().id());
                std::thread::sleep(Duration::from_millis(1));
            });
            if ids.lock().len() > 1 {
                return;
            }
        }
        panic!("there are no helpers");
    }

    #[test]
    fn panics_are_propagated_after_all_the_calls_are_finished() {
        let caller = std::thread::current().id();
        for is_caller_panicking in [false, true] {
            let (running, panics) = (AtomicUsize::new(0), AtomicUsize::new(0));
            let result = catch_unwind(AssertUnwindSafe(|| {
                process(1000, |_| {
                    running.fetch_add(1, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(1));
                    running.fetch_sub(1, Ordering::Relaxed);
                    if (std::thread::current().id() == caller) == is_caller_panicking {
                        panics.fetch_add(1, Ordering::Relaxed);
                        panic!("expected");
                    }
                });
            }));
            assert_eq!(running.into_inner(), 0);
            assert_eq!(result.is_err(), panics.into_inner() > 0);
            if let Err(panic) = result {
                assert_eq!(panic.downcast_ref(), Some(&"expected"));
            }
        }
    }
}
