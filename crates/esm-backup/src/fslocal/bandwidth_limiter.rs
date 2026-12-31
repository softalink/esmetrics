//! Limits the bytes read and written per second.
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context, Result};
use crossbeam_channel::{Sender, bounded, select, tick};
use parking_lot::{Condvar, Mutex};

use super::PartWriter;

pub(super) struct BandwidthLimiter {
    quota: Arc<Quota>,
    /// Dropping it stops the updater.
    stop: Option<Sender<()>>,
    updater: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Quota {
    /// The bytes left for the current second.
    left: Mutex<usize>,
    renewed: Condvar,
}

impl BandwidthLimiter {
    /// `per_second_limit` must be positive.
    pub(super) fn new(per_second_limit: usize) -> Result<Self> {
        let quota = Arc::new(Quota::default());
        let (stop, stopped) = bounded::<()>(0);
        let q = Arc::clone(&quota);
        let ticks = tick(Duration::from_secs(1));
        let update = move || {
            loop {
                select! {
                    recv(ticks) -> _ => {}
                    recv(stopped) -> _ => return,
                }
                *q.left.lock() = per_second_limit;
                q.renewed.notify_one();
            }
        };
        let updater = std::thread::Builder::new().name("bandwidth-limiter".into()).spawn(update);
        let updater = updater.context("cannot start the bandwidth limiter")?;
        Ok(Self { quota, stop: Some(stop), updater: Some(updater) })
    }

    /// Returns the number in the range `1..=n`: the allowed quota for now.
    ///
    /// Blocks until at least 1 can be returned. `n` must be positive.
    fn get_quota(&self, n: usize) -> usize {
        let mut left = self.quota.left.lock();
        while *left == 0 {
            self.quota.renewed.wait(&mut left);
        }
        let quota = n.min(*left);
        *left -= quota;
        if *left > 0 {
            self.quota.renewed.notify_one();
        }
        quota
    }
}

impl Drop for BandwidthLimiter {
    fn drop(&mut self) {
        self.stop = None;
        if let Some(updater) = self.updater.take() {
            let _ = updater.join();
        }
    }
}

pub(super) struct LimitedReader<R> {
    pub r: R,
    pub limiter: Arc<BandwidthLimiter>,
}

impl<R: Read> Read for LimitedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let quota = self.limiter.get_quota(buf.len());
        self.r.read(&mut buf[..quota])
    }
}

pub(super) struct LimitedWriter<W> {
    pub w: W,
    pub limiter: Arc<BandwidthLimiter>,
}

impl<W: Write> Write for LimitedWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let quota = self.limiter.get_quota(buf.len());
        self.w.write_all(&buf[..quota])?;
        Ok(quota)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.w.flush()
    }
}

impl<W: PartWriter> PartWriter for LimitedWriter<W> {
    fn close(self: Box<Self>) -> Result<()> {
        Box::new(self.w).close()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn limits_reads_and_writes() {
        let limiter = Arc::new(BandwidthLimiter::new(1000).unwrap());
        let start = Instant::now();
        let mut out = Vec::new();
        // A read at the end of the data takes quota too, as in Go.
        let mut r = LimitedReader { r: &[7u8; 1500][..], limiter: Arc::clone(&limiter) };
        let mut buf = [0; 500];
        while out.len() < 1500 {
            let n = r.read(&mut buf).unwrap();
            out.extend_from_slice(&buf[..n]);
        }
        assert_eq!(out, [7; 1500]);
        let mut w = LimitedWriter { w: Vec::new(), limiter };
        w.write_all(&out).unwrap();
        assert_eq!(w.w, out);
        // The quota of the first second is given after a second, and 3000 bytes need three of them.
        assert!(start.elapsed() >= Duration::from_millis(2900), "{:?}", start.elapsed());
    }
}
