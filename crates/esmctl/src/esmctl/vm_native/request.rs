//! A single export/import request.
use std::io::{self, Read};
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_backup::Context;
use esm_runtime::redact;
use parking_lot::Mutex;

use super::{BYTES_TRANSFERRED_TOTAL, REQUESTS_COMPLETED, Urls, VmNativeProcessor};
use crate::barpool::Bar;
use crate::limiter::Limiter;
use crate::migrationstate::{State, Unit};
use crate::native::Filter;
use crate::stdlog;

pub struct NativeRequest {
    pub filter: Filter,
    /// Is set if the state is tracked.
    pub unit: Option<Unit>,
}

/// What has happened to the exported data.
#[derive(Default)]
struct Copied {
    bytes: u64,
    /// All the data was read.
    is_complete: bool,
    /// Reading has failed.
    error: Option<io::Error>,
}

/// Passes the exported data to the import request.
struct ExportReader {
    reader: Box<dyn Read + Send>,
    bar: Option<Arc<Bar>>,
    limiter: Limiter,
    copied: Arc<Mutex<Copied>>,
}

impl Read for ExportReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let result = self.reader.read(buf);
        let mut copied = self.copied.lock();
        match &result {
            Ok(0) => copied.is_complete = true,
            Ok(n) => {
                copied.bytes += *n as u64;
                drop(copied);
                if let Some(bar) = &self.bar {
                    bar.add(*n as i64);
                }
                self.limiter.register(*n);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => copied.error = Some(io::Error::new(e.kind(), e.to_string())),
        }
        result
    }
}

impl VmNativeProcessor {
    /// Makes the request, and marks it as done.
    pub(super) fn process(
        &self,
        ctx: &Context,
        state: Option<&State>,
        r: &NativeRequest,
        urls: &Urls,
        bar: &Arc<Bar>,
    ) -> Result<()> {
        if let (Some(state), Some(unit)) = (state, &r.unit) {
            self.run_with_retries(ctx, &r.filter, urls)?;
            state.mark_done(unit)?;
            bar.increment();
        } else {
            self.run_single(ctx, &r.filter, &urls.src, &urls.dst, Some(bar))?;
        }
        REQUESTS_COMPLETED.inc();
        Ok(())
    }

    fn run_with_retries(&self, ctx: &Context, f: &Filter, urls: &Urls) -> Result<()> {
        let (attempts, result) = self.backoff.retry(ctx, || self.run_single(ctx, f, &urls.src, &urls.dst, None));
        self.stats.lock().retries += attempts;
        result.map_err(|e| {
            let (src, dst) = (redact::url(&urls.src), redact::url(&urls.dst));
            anyhow!("failed to migrate from {src} to {dst} (retry attempts: {attempts}): {e:#}\nwith filter {f}")
        })
    }

    /// Exports data and imports it at the same time. The transferred bytes are shown by `bar`.
    pub(super) fn run_single(
        &self,
        ctx: &Context,
        f: &Filter,
        src_url: &str,
        dst_url: &str,
        bar: Option<&Arc<Bar>>,
    ) -> Result<()> {
        let reader = self.src.export(ctx, src_url, f).context("failed to init export pipe")?;
        if bar.is_some_and(|bar| bar.count_bytes()) {
            stdlog::write(&format!("Continue import process with filter {f}:\n"));
        }
        let copied: Arc<Mutex<Copied>> = Arc::default();
        let body = ExportReader {
            reader,
            bar: bar.cloned(),
            limiter: Limiter::new(self.rate_limit),
            copied: Arc::clone(&copied),
        };
        // The export ends when `body` is dropped. A failed export aborts the import request, so that neither the source
        // nor the destination waits until server-side timeout.
        let imported = self.dst.import(ctx, dst_url, body);
        let Copied { bytes, is_complete, error } = std::mem::take(&mut *copied.lock());
        if is_complete {
            let mut stats = self.stats.lock();
            stats.bytes += bytes;
            stats.requests += 1;
            BYTES_TRANSFERRED_TOTAL.add(bytes);
            return imported;
        }
        let dst = self.dst.shown_addr();
        match (error, imported) {
            (Some(e), _) => Err(anyhow!(e).context(format!("failed to write into {dst:?}"))),
            (None, Err(e)) => Err(e.context(format!("failed to import {dst}"))),
            // The destination has responded without reading everything.
            (None, Ok(())) => bail!("failed to write into {dst:?}: io: read/write on closed pipe"),
        }
    }
}
