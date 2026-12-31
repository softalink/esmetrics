//! What the modes have in common.
use std::io::BufRead;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use anyhow::{Context as _, Error, Result, anyhow};
use crossbeam_channel::{Receiver, Sender, bounded, select, unbounded};
use esm_backup::Context;
use esm_runtime::metrics::Counter;

use crate::stdlog::{print_stdout, println};
use crate::terminal::is_stdout_terminal;
use crate::vm::{ImportError, Importer};

/// Don't ask for confirmations.
pub static IS_SILENT: AtomicBool = AtomicBool::new(false);

/// Asks for a confirmation if the output is a terminal.
pub fn prompt(ctx: &Context, question: &str) -> Result<bool> {
    if IS_SILENT.load(Ordering::Relaxed) || !is_stdout_terminal() {
        return Ok(true);
    }
    print_stdout(&format!("{question} [Y/n] "));
    let (tx, answer) = bounded(1);
    // Reading can't be interrupted, so the thread is abandoned on cancel.
    let reader = std::thread::Builder::new().name("prompt".to_owned()).spawn(move || {
        let mut answer = String::new();
        let result = std::io::stdin().lock().read_line(&mut answer);
        let _ = tx.send(result.map(|_| answer));
    });
    reader.context("cannot read the answer")?;
    select! {
        recv(ctx.done()) -> _ => {
            println("\nCanceled.");
            Ok(false)
        }
        recv(answer) -> answer => {
            let answer = answer?.context("cannot read the answer")?;
            // Go panics at the end of the input.
            if !answer.ends_with('\n') {
                return Err(anyhow!("cannot read the answer: EOF"));
            }
            Ok(matches!(answer.trim().to_lowercase().as_str(), "" | "yes" | "y"))
        }
    }
}

/// Describes the time range of the batch which wasn't imported.
pub fn wrap_err(err: ImportError, is_verbose: bool) -> Error {
    let ImportError { batch, err } = err;
    let (mut min_ts, mut max_ts) = (0, 0);
    let mut series = String::new();
    // Go panics for series without samples.
    for ts in &batch {
        let (Some(&first), Some(&last)) = (ts.timestamps.first(), ts.timestamps.last()) else { continue };
        if min_ts < first || min_ts == 0 {
            min_ts = first;
        }
        max_ts = max_ts.max(last);
        if is_verbose {
            series += &format!("{ts} for timestamps range {first} - {last}\n");
        }
    }
    let hint = if is_verbose { "" } else { "(enable `--verbose` output to get more details)" };
    let range = format!("timestamps range {min_ts} - {max_ts} {hint}\n{series}");
    match err {
        None => anyhow!("%!w(<nil>)\n\tLatest delivered batch for {range}"),
        Some(err) => anyhow!("{err:#}\n\tImporting batch failed for {range}"),
    }
}

/// Why no more items are processed.
pub enum Stop {
    /// A worker has failed.
    Worker(Error),
    /// An import request has failed.
    Import(ImportError),
    Canceled,
}

impl Stop {
    /// `worker_error` describes the errors of the workers.
    pub fn into_error(self, worker_error: &'static str, is_verbose: bool, errors_total: &Counter) -> Error {
        match self {
            Stop::Worker(e) => e.context(worker_error),
            Stop::Import(e) => {
                errors_total.inc();
                wrap_err(e, is_verbose).context("import process failed")
            }
            Stop::Canceled => anyhow!("context canceled"),
        }
    }
}

/// Threads which process items. Each one ends at its first error.
///
/// If one fails, then the others aren't waited for, as the program ends soon.
pub struct Workers<T> {
    items: Sender<T>,
    errors: Receiver<Error>,
    threads: Vec<JoinHandle<()>>,
}

impl<T: Send + 'static> Workers<T> {
    /// Up to `queue_size` items wait for the `n` workers.
    pub fn start(
        n: usize,
        queue_size: usize,
        work: impl Fn(usize, T) -> Result<()> + Send + Sync + 'static,
    ) -> Result<Workers<T>> {
        let (items, received) = bounded::<T>(queue_size);
        let (errors_tx, errors) = unbounded();
        let work = Arc::new(work);
        let threads = (0..n).map(|i| {
            let (work, received, errors) = (Arc::clone(&work), received.clone(), errors_tx.clone());
            let thread = std::thread::Builder::new().name(format!("worker-{i}"));
            thread.spawn(move || {
                for item in received {
                    if let Err(e) = work(i, item) {
                        let _ = errors.send(e);
                        return;
                    }
                }
            })
        });
        let threads = threads.collect::<std::io::Result<_>>().context("cannot start a worker")?;
        Ok(Workers { items, errors, threads })
    }

    /// Passes the item to a worker.
    pub fn send(&self, item: T, ctx: Option<&Context>, importer: Option<&Importer>) -> Result<(), Stop> {
        let never_ctx = crossbeam_channel::never();
        let never_importer = crossbeam_channel::never();
        let canceled = ctx.map_or(&never_ctx, Context::done);
        let import_errors = importer.map_or(&never_importer, Importer::errors);
        let worker_error =
            |e: Result<Error, _>| Stop::Worker(e.unwrap_or_else(|_| anyhow!("all the workers have failed")));
        // All the workers end only after errors.
        select! {
            recv(canceled) -> _ => Err(Stop::Canceled),
            recv(self.errors) -> e => Err(worker_error(e)),
            recv(import_errors) -> e => Err(Stop::Import(e.unwrap_or_else(|_| {
                ImportError { batch: Vec::new(), err: Some(anyhow!("process aborted")) }
            }))),
            send(self.items, item) -> res => res.map_err(|_| worker_error(self.errors.recv())),
        }
    }

    /// Waits until everything is processed, and returns the first error.
    pub fn finish(self) -> Result<()> {
        drop(self.items);
        for thread in self.threads {
            // A panic aborts the release build.
            let _ = thread.join();
        }
        self.errors.try_recv().map_or(Ok(()), Err)
    }
}

/// Waits until all the samples are imported.
pub fn close_importer(importer: &Importer, is_verbose: bool, on_error: impl Fn()) -> Result<()> {
    importer.close();
    match importer.errors().iter().find(|e| e.err.is_some()) {
        Some(e) => {
            on_error();
            Err(wrap_err(e, is_verbose).context("import process failed"))
        }
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::TimeSeries;

    #[test]
    fn describes_failed_batches() {
        let ts = |name: &str, timestamps: &[i64]| TimeSeries {
            name: name.to_owned(),
            timestamps: timestamps.to_vec(),
            values: vec![0.0; timestamps.len()],
            ..TimeSeries::default()
        };
        let err =
            |err: Option<Error>| ImportError { batch: vec![ts("a", &[5, 9]), ts("b", &[]), ts("c", &[3, 7])], err };
        assert_eq!(
            wrap_err(err(Some(anyhow!("oops"))), false).to_string(),
            "oops\n\tImporting batch failed for timestamps range 5 - 9 (enable `--verbose` output to get more details)\n"
        );
        assert_eq!(
            wrap_err(err(Some(anyhow!("oops"))), true).to_string(),
            "oops\n\tImporting batch failed for timestamps range 5 - 9 \n\
             a for timestamps range 5 - 9\nc for timestamps range 3 - 7\n"
        );
    }

    #[test]
    fn workers_stop_on_errors() {
        let workers = Workers::start(2, 0, |_, n: i32| if n == 3 { Err(anyhow!("bad {n}")) } else { Ok(()) }).unwrap();
        for n in 0..4 {
            assert!(workers.send(n, None, None).is_ok());
        }
        assert_eq!(workers.finish().unwrap_err().to_string(), "bad 3");

        let workers = Workers::start(1, 0, |_, n: i32| Err(anyhow!("bad {n}"))).unwrap();
        assert!(workers.send(1, None, None).is_ok());
        // The error may be noticed before the worker has ended.
        assert!(matches!(workers.send(2, None, None), Err(Stop::Worker(e)) if e.to_string() == "bad 1"));

        let ctx = Context::default();
        ctx.cancel();
        let workers = Workers::start(0, 0, |_, _: i32| Ok(())).unwrap();
        assert!(matches!(workers.send(1, Some(&ctx), None), Err(Stop::Canceled | Stop::Worker(_))));
        let workers = Workers::start(1, 1, |_, n: i32| Err(anyhow!("bad {n}"))).unwrap();
        assert!(workers.send(1, None, None).is_ok());
        assert_eq!(workers.finish().unwrap_err().to_string(), "bad 1");
        assert!(Workers::start(1, 0, |_, _: i32| Ok(())).unwrap().finish().is_ok());
    }
}
