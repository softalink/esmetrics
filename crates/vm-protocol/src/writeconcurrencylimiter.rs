//! `lib/writeconcurrencylimiter`: limits the number of concurrently processed insert requests.
//! It lives here until `lib/httpserver` offers a place for it.
use std::fmt;
use std::io::{self, Read};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, bounded};
use vm_runtime::metrics::{Counter, get_or_create_counter};
use vm_runtime::{cgroup, flag, metrics};

flag!(MAX_CONCURRENT_INSERTS: i64, "maxConcurrentInserts", 2 * cgroup::available_cpus() as i64,
    "The maximum number of concurrent insert requests. \
     Set higher value when clients send data over slow networks. \
     Default value depends on the number of available CPU cores. It should work fine in most cases since it minimizes resource usage. \
     See also -insert.maxQueueDuration", hint = "2x CPU cores");
flag!(MAX_QUEUE_DURATION: Duration, "insert.maxQueueDuration", Duration::from_secs(60),
    "The maximum duration to wait in the queue when -maxConcurrentInserts concurrent insert requests are executed");

/// `httpserver.ErrorWithStatusCode`: an error that selects the HTTP response status.
#[derive(Debug)]
pub struct ErrorWithStatusCode {
    pub err: String,
    pub status_code: u16,
}

impl fmt::Display for ErrorWithStatusCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.err)
    }
}

impl std::error::Error for ErrorWithStatusCode {}

static LIMIT_CH: LazyLock<(Sender<()>, Receiver<()>)> =
    LazyLock::new(|| bounded((*MAX_CONCURRENT_INSERTS.get()).max(0) as usize));

static REACHED: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_concurrent_insert_limit_reached_total"));
static TIMEOUT: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_concurrent_insert_limit_timeout_total"));

inventory::submit! {
    metrics::Init(|| {
        LazyLock::force(&REACHED);
        LazyLock::force(&TIMEOUT);
        metrics::register_gauge("vm_concurrent_insert_capacity", || LIMIT_CH.0.capacity().unwrap_or(0) as f64);
        metrics::register_gauge("vm_concurrent_insert_current", || LIMIT_CH.0.len() as f64);
    })
}

/// Obtains a concurrency token. It must be returned with [`dec_concurrency`].
pub fn inc_concurrency() -> Result<(), ErrorWithStatusCode> {
    let tx = &LIMIT_CH.0;
    if tx.try_send(()).is_ok() {
        return Ok(());
    }
    REACHED.inc();
    let max_queue = *MAX_QUEUE_DURATION.get();
    tx.send_timeout((), max_queue).map_err(|_| {
        TIMEOUT.inc();
        ErrorWithStatusCode {
            err: format!(
                "cannot process insert request for {:.3} seconds because {} concurrent insert requests are executed. \
                 Possible solutions: to reduce workload; to increase compute resources at the server; \
                 to increase -insert.maxQueueDuration; to increase -maxConcurrentInserts",
                max_queue.as_secs_f64(),
                MAX_CONCURRENT_INSERTS.get()
            ),
            status_code: 503,
        }
    })
}

/// Returns a token obtained with [`inc_concurrency`].
pub fn dec_concurrency() {
    let _ = LIMIT_CH.1.try_recv();
}

/// A concurrency token released on drop.
pub struct Token(());

impl Token {
    pub fn obtain() -> Result<Token, ErrorWithStatusCode> {
        inc_concurrency().map(|()| Token(()))
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        dec_concurrency();
    }
}

/// A reader that releases its concurrency token while it waits for data.
pub struct Reader<R> {
    r: R,
    token: Option<Token>,
}

impl<R: Read> Reader<R> {
    pub fn new(r: R) -> Result<Self, ErrorWithStatusCode> {
        Ok(Self { r, token: Some(Token::obtain()?) })
    }
}

impl<R: Read> Read for Reader<R> {
    fn read(&mut self, p: &mut [u8]) -> io::Result<usize> {
        self.token = None;
        let res = self.r.read(p);
        self.token = Some(Token::obtain().map_err(io::Error::other)?);
        res.map_err(|e| {
            if e.kind() != io::ErrorKind::UnexpectedEof {
                return e;
            }
            io::Error::new(
                e.kind(),
                format!(
                    "{e}: while reading the request body. This might be caused by a timeout on the client side. \
                     Possible solutions: to lower -insert.maxQueueDuration below the client’s timeout; to increase the client-side timeout; \
                     to increase compute resources at the server; to increase -maxConcurrentInserts"
                ),
            )
        })
    }
}
