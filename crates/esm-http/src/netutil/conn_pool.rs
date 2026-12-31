//! `conn_pool.go`: pools of the RPC connections between the nodes of a cluster.
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Once};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender};
use esm_runtime::metrics::Set;
use esm_runtime::{clock, panicf};
use esm_util::fasttime;
use parking_lot::Mutex;

use super::TcpDialer;
use super::statdial::DialError;
use crate::handshake::{BufferedConn, Conn, Func};

/// The limit on concurrent dials of a pool, see [`init_concurrent_dial_limit`].
static CONCURRENT_DIAL_LIMIT: AtomicUsize = AtomicUsize::new(8);

/// All the pools which aren't stopped.
static CONN_POOLS: Mutex<Vec<Arc<ConnPool>>> = Mutex::new(Vec::new());

/// Connections used so recently are taken from the pool without checking them, in seconds.
const FRESH_CONN_AGE: u64 = 5;
/// Connections which are idle for longer are closed, in seconds.
const MAX_IDLE_AGE: u64 = 120;
/// This many connections are kept even if they are idle.
const MIN_IDLE_CONNS: usize = 3;
const IDLE_CONNS_CHECK_INTERVAL: Duration = Duration::from_secs(17);
const AVAILABILITY_CHECK_INTERVAL: Duration = Duration::from_secs(1);
/// How often waiting for a connection checks whether the request is canceled.
const WAIT_INTERVAL: Duration = Duration::from_millis(100);

/// Fails if the request which needs the connection is canceled or out of time.
pub type CheckCanceled<'a> = &'a dyn Fn() -> Result<()>;

/// Sets the limit on concurrent dials of the pools created later: half of `concurrent_request_limit`, but 8 to 64.
pub fn init_concurrent_dial_limit(concurrent_request_limit: usize) {
    CONCURRENT_DIAL_LIMIT.store((concurrent_request_limit / 2).clamp(8, 64), Ordering::Relaxed);
}

struct IdleConn {
    bc: BufferedConn,
    /// A unix timestamp.
    last_active_time: u64,
}

#[derive(Default)]
struct State {
    conns: Vec<IdleConn>,
    is_stopped: bool,
    /// The error of the last dial. While it is set, connections aren't dialed for requests.
    ///
    /// This reduces the time needed for finding out that a node is unavailable.
    /// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/711#issuecomment-1160363187>
    last_dial_error: Option<DialFailed>,
}

/// A dial error, shared by all the requests which fail because of it.
#[derive(Clone, Debug)]
struct DialFailed(Arc<anyhow::Error>);

impl std::fmt::Display for DialFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for DialFailed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}

/// A pool of connections to one address.
pub struct ConnPool {
    d: TcpDialer,
    /// Holds a message per running dial. The limit prevents creating too many connections on spikes of the workload.
    /// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/2552>
    dials: (Sender<()>, Receiver<()>),
    name: String,
    handshake: Func,
    compression_level: i32,
    state: Mutex<State>,
}

/// The place of a running dial.
struct DialSlot<'a>(&'a Receiver<()>);

impl Drop for DialSlot<'_> {
    fn drop(&mut self) {
        // The slot was taken by sending into the channel, so there is a message.
        let _ = self.0.try_recv();
    }
}

impl ConnPool {
    /// Creates a pool of connections to `addr`, and tries to establish the first one.
    ///
    /// `name` is used in the metrics registered at `ms`. `compression_level <= 0` disables the compression.
    ///
    /// Call [`Self::must_stop`] when the pool is no longer needed.
    pub fn new(
        ms: &Set,
        name: &str,
        addr: &str,
        handshake: Func,
        compression_level: i32,
        dial_timeout: Duration,
        user_timeout: Duration,
    ) -> Arc<Self> {
        let cp = Arc::new(Self {
            d: TcpDialer::new(ms, name, addr, dial_timeout, user_timeout),
            dials: crossbeam_channel::bounded(CONCURRENT_DIAL_LIMIT.load(Ordering::Relaxed)),
            name: name.to_owned(),
            handshake,
            compression_level,
            state: Mutex::default(),
        });
        cp.dial_idle_conn();
        let labels = format!("name={name:?}, addr={addr:?}");
        let pool = Arc::clone(&cp);
        ms.new_gauge(&format!("vm_tcpdialer_conns_idle{{{labels}}}"), move || pool.state.lock().conns.len() as f64);
        let pool = Arc::clone(&cp);
        ms.new_gauge(&format!("vm_tcpdialer_addr_available{{{labels}}}"), move || {
            let state = pool.state.lock();
            f64::from(!state.conns.is_empty() || state.last_dial_error.is_none())
        });
        CONN_POOLS.lock().push(Arc::clone(&cp));
        start_background_checks();
        cp
    }

    /// Closes the idle connections. [`Self::get`] fails after that, and [`Self::put`] closes the returned connections.
    pub fn must_stop(self: &Arc<Self>) {
        let (is_stopped, conns) = {
            let mut state = self.state.lock();
            (std::mem::replace(&mut state.is_stopped, true), std::mem::take(&mut state.conns))
        };
        conns.iter().for_each(|c| c.bc.close());
        if is_stopped {
            panicf!("BUG: MustStop is called multiple times");
        }
        CONN_POOLS.lock().retain(|cp| !Arc::ptr_eq(cp, self));
    }

    /// The address of the connections.
    pub fn addr(&self) -> &str {
        self.d.addr()
    }

    /// Returns an idle connection, or a new one if there are none.
    pub fn get(&self, check_canceled: CheckCanceled<'_>) -> Result<BufferedConn> {
        loop {
            if let Some(bc) = self.try_get_conn()? {
                return Ok(bc);
            }
            if self.dials.0.try_send(()).is_ok() {
                let _slot = DialSlot(&self.dials.1);
                return self.dial_and_handshake();
            }
            // A connection may be put to the pool while waiting for the running dials.
            check_canceled()?;
            clock::sleep(WAIT_INTERVAL);
        }
    }

    /// Returns a new connection.
    pub fn dial(&self, check_canceled: CheckCanceled<'_>) -> Result<BufferedConn> {
        loop {
            check_canceled()?;
            if let Some(err) = self.state.lock().last_dial_error.clone() {
                return Err(err.into());
            }
            if self.dials.0.send_timeout((), WAIT_INTERVAL).is_ok() {
                break;
            }
        }
        let _slot = DialSlot(&self.dials.1);
        check_canceled()?;
        if let Some(err) = self.state.lock().last_dial_error.clone() {
            return Err(err.into());
        }
        self.dial_and_handshake()
    }

    fn dial_and_handshake(&self) -> Result<BufferedConn> {
        let dialed = self.d.dial().map_err(|e| anyhow!("cannot dial {}: {}", self.addr(), dial_error_text(&e)));
        let dialed = dialed.map_err(|e| DialFailed(Arc::new(e)));
        self.state.lock().last_dial_error = dialed.as_ref().err().cloned();
        let c: Arc<dyn Conn> = Arc::new(dialed?);
        // The error of the handshake isn't a dial error, since the connection has been established.
        (self.handshake)(Arc::clone(&c), self.compression_level).map_err(|e| {
            c.close();
            e.context(format!("cannot perform {:?} handshake with server {:?}", self.name, self.addr()))
        })
    }

    fn try_get_conn(&self) -> Result<Option<BufferedConn>> {
        loop {
            let IdleConn { bc, last_active_time } = {
                let mut state = self.state.lock();
                if state.is_stopped {
                    bail!("conn pool to {} cannot be used, since it is stopped", self.addr());
                }
                match (state.conns.pop(), &state.last_dial_error) {
                    (Some(c), _) => c,
                    (None, Some(err)) => return Err(err.clone().into()),
                    (None, None) => return Ok(None),
                }
            };
            let age = fasttime::unix_timestamp().saturating_sub(last_active_time);
            if age < FRESH_CONN_AGE || is_conn_alive(bc.raw()) {
                return Ok(Some(bc));
            }
            bc.close();
        }
    }

    /// Returns the connection to the pool. Broken and closed connections mustn't be returned.
    pub fn put(&self, bc: BufferedConn) {
        if bc.set_deadline(None).is_err() {
            bc.close();
            return;
        }
        let mut state = self.state.lock();
        if state.is_stopped {
            drop(state);
            bc.close();
            return;
        }
        state.conns.push(IdleConn { bc, last_active_time: fasttime::unix_timestamp() });
    }

    /// Closes the connections which are idle for long, except for a few ones.
    ///
    /// This reduces the number of connections after spikes of the query rate.
    /// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/2508>
    fn close_idle_conns(&self) {
        let deadline = fasttime::unix_timestamp().saturating_sub(MAX_IDLE_AGE);
        let mut state = self.state.lock();
        if state.conns.len() < MIN_IDLE_CONNS {
            return;
        }
        let (mut active, mut idle): (Vec<_>, Vec<_>) =
            std::mem::take(&mut state.conns).into_iter().partition(|c| c.last_active_time > deadline);
        let kept = MIN_IDLE_CONNS.saturating_sub(active.len()).min(idle.len());
        active.extend(idle.drain(..kept));
        state.conns = active;
        drop(state);
        idle.iter().for_each(|c| c.bc.close());
    }

    fn is_unavailable(&self) -> bool {
        let state = self.state.lock();
        !state.is_stopped && state.last_dial_error.is_some()
    }

    /// Dials a connection for the pool, which also updates the error of the last dial.
    fn dial_idle_conn(&self) {
        if let Ok(bc) = self.dial_and_handshake() {
            self.put(bc);
        }
    }
}

/// Starts the threads which look after all the pools, unless they run already.
fn start_background_checks() {
    static STARTED: Once = Once::new();
    let start = |name: &str, interval: Duration, check: fn()| {
        let thread = std::thread::Builder::new().name(name.to_owned()).spawn(move || {
            loop {
                clock::sleep(interval);
                check();
            }
        });
        if let Err(e) = thread {
            panicf!("FATAL: cannot start a thread for connection pools: {}", e);
        }
    };
    STARTED.call_once(|| {
        start("conn-pool-idle", IDLE_CONNS_CHECK_INTERVAL, || {
            conn_pools().iter().for_each(|cp| cp.close_idle_conns());
        });
        start("conn-pool-avail", AVAILABILITY_CHECK_INTERVAL, check_availability);
    });
}

fn conn_pools() -> Vec<Arc<ConnPool>> {
    CONN_POOLS.lock().clone()
}

/// Dials the addresses which weren't available the last time.
fn check_availability() {
    let unavailable: Vec<_> = conn_pools().into_iter().filter(|cp| cp.is_unavailable()).collect();
    std::thread::scope(|s| {
        for cp in &unavailable {
            // Without a thread, the address is checked the next time.
            let _ = std::thread::Builder::new().spawn_scoped(s, || cp.dial_idle_conn());
        }
    });
}

/// Whether the peer keeps the idle connection open. Data on such a connection means that it is broken.
fn is_conn_alive(c: &dyn Conn) -> bool {
    let deadline = clock::monotonic_nanos() + 5_000_000;
    if c.set_read_deadline(Some(deadline)).is_err() {
        return false;
    }
    let result = c.read(&mut [0]);
    let is_reset = c.set_read_deadline(None).is_ok();
    is_reset && result.is_err_and(|e| e.kind() == std::io::ErrorKind::TimedOut)
}

/// The error text of Go, which other nodes of the cluster and their logs show, too.
fn dial_error_text(e: &DialError) -> String {
    let reason = match e.source.kind() {
        _ if e.source.raw_os_error().is_some() => {
            let text = e.source.to_string();
            format!("connect: {}", text.split(" (os error").next().unwrap_or(&text).to_lowercase())
        }
        std::io::ErrorKind::TimedOut => "i/o timeout".to_owned(),
        _ => return e.to_string(),
    };
    format!("dial {} {}: {reason}", e.network, e.addr.as_deref().unwrap_or_default())
}

#[cfg(test)]
mod tests;
