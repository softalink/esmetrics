//! `lib/writeconcurrencylimiter`: bounds the number of inserts processed at once.
use std::io::{self, Read};
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Result, anyhow};
use crossbeam_channel::{Receiver, Sender};
use vm_runtime::{cgroup, counter, flag, metrics};

use crate::httpserver::with_status_code;

flag!(
    MAX_CONCURRENT_INSERTS: i64,
    "maxConcurrentInserts",
    2 * cgroup::available_cpus() as i64,
    "The maximum number of concurrent insert requests. Set higher value when clients send data over slow networks. Default value depends on the number of available CPU cores. It should work fine in most cases since it minimizes resource usage. See also -insert.maxQueueDuration",
    hint = "2x CPU cores"
);
flag!(
    MAX_QUEUE_DURATION: Duration,
    "insert.maxQueueDuration",
    Duration::from_secs(60),
    "The maximum duration to wait in the queue when -maxConcurrentInserts concurrent insert requests are executed"
);

counter!(LIMIT_REACHED, "vm_concurrent_insert_limit_reached_total");
counter!(LIMIT_TIMEOUT, "vm_concurrent_insert_limit_timeout_total");

/// The tokens: one message per running insert.
static TOKENS: LazyLock<(Sender<()>, Receiver<()>)> = LazyLock::new(|| {
    let capacity = usize::try_from(*MAX_CONCURRENT_INSERTS.get()).unwrap_or(0);
    crossbeam_channel::bounded(capacity)
});

vm_runtime::inventory::submit! {
    metrics::Init(|| {
        metrics::register_gauge("vm_concurrent_insert_capacity", || TOKENS.0.capacity().unwrap_or(0) as f64);
        metrics::register_gauge("vm_concurrent_insert_current", || TOKENS.0.len() as f64);
    })
}

/// Obtains a token from `-maxConcurrentInserts`, to be returned with [`dec_concurrency`].
/// Fails with status 503 after `-insert.maxQueueDuration`.
pub fn inc_concurrency() -> Result<()> {
    if TOKENS.0.try_send(()).is_ok() {
        return Ok(());
    }
    LIMIT_REACHED.inc();
    let wait = *MAX_QUEUE_DURATION.get();
    if TOKENS.0.send_timeout((), wait).is_ok() {
        return Ok(());
    }
    LIMIT_TIMEOUT.inc();
    let err = anyhow!(
        "cannot process insert request for {:.3} seconds because {} concurrent insert requests are executed. Possible solutions: to reduce workload; to increase compute resources at the server; to increase -insert.maxQueueDuration; to increase -maxConcurrentInserts",
        wait.as_secs_f64(),
        MAX_CONCURRENT_INSERTS.get()
    );
    Err(with_status_code(err, 503))
}

pub fn dec_concurrency() {
    let _ = TOKENS.1.try_recv();
}

/// A reader holding a token except while it reads, so that slow clients don't count.
pub struct Reader<R> {
    r: R,
    holds_token: bool,
}

impl<R: Read> Reader<R> {
    pub fn new(r: R) -> Result<Self> {
        inc_concurrency()?;
        Ok(Self { r, holds_token: true })
    }
}

impl<R> Drop for Reader<R> {
    fn drop(&mut self) {
        if self.holds_token {
            dec_concurrency();
        }
    }
}

impl<R: Read> Read for Reader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if std::mem::take(&mut self.holds_token) {
            dec_concurrency();
        }
        let result = self.r.read(buf);
        // The status code of the error survives inside the io::Error.
        inc_concurrency().map_err(|e| io::Error::other(e.downcast::<crate::httpserver::ErrorWithStatusCode>().map_or_else(
            |e| Box::<dyn std::error::Error + Send + Sync>::from(e),
            |e| Box::new(e),
        )))?;
        self.holds_token = true;
        result.map_err(|e| {
            if e.kind() != io::ErrorKind::UnexpectedEof {
                return e;
            }
            io::Error::new(
                e.kind(),
                format!(
                    "{e}: while reading the request body. This might be caused by a timeout on the client side. Possible solutions: to lower -insert.maxQueueDuration below the client’s timeout; to increase the client-side timeout; to increase compute resources at the server; to increase -maxConcurrentInserts"
                ),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_concurrency() {
        let capacity = *MAX_CONCURRENT_INSERTS.get();
        let mut readers: Vec<_> = (0..capacity).map(|_| Reader::new(&b"data"[..]).unwrap()).collect();
        assert_eq!(TOKENS.0.len() as i64, capacity);
        // Reading releases the token and takes it back.
        let mut data = Vec::new();
        readers[0].read_to_end(&mut data).unwrap();
        assert_eq!(data, b"data");
        assert_eq!(TOKENS.0.len() as i64, capacity);
        drop(readers);
        assert_eq!(TOKENS.0.len(), 0);
    }
}
