//! `metrics.Counter`, `metrics.FloatCounter` and `metrics.Gauge`.
use std::fmt::Write;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;

use crate::gofmt::format_g;

/// Monotonic (by convention) integer counter.
#[derive(Default)]
pub struct Counter(AtomicU64);

impl Counter {
    pub fn inc(&self) {
        self.add(1);
    }
    pub fn add(&self, n: u64) {
        self.0.fetch_add(n, Ordering::Relaxed);
    }
    pub fn add_int64(&self, n: i64) {
        self.add(n as u64);
    }
    pub fn dec(&self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
    pub fn set(&self, n: u64) {
        self.0.store(n, Ordering::Relaxed);
    }
    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
    pub(super) fn marshal_to(&self, name: &str, out: &mut String) {
        // Writing to a String cannot fail.
        let _ = writeln!(out, "{name} {}", self.get());
    }
}

/// A float64 counter.
#[derive(Default)]
pub struct FloatCounter(Mutex<f64>);

impl FloatCounter {
    pub fn add(&self, n: f64) {
        *self.0.lock() += n;
    }
    pub fn sub(&self, n: f64) {
        *self.0.lock() -= n;
    }
    pub fn set(&self, n: f64) {
        *self.0.lock() = n;
    }
    pub fn get(&self) -> f64 {
        *self.0.lock()
    }
    pub(super) fn marshal_to(&self, name: &str, out: &mut String) {
        let _ = writeln!(out, "{name} {}", format_g(self.get()));
    }
}

type Callback = Box<dyn Fn() -> f64 + Send + Sync>;

/// A float64 gauge, either set by the owner or computed by a callback.
#[derive(Default)]
pub struct Gauge {
    bits: AtomicU64,
    f: Option<Callback>,
}

impl Gauge {
    pub(super) fn with_callback(f: impl Fn() -> f64 + Send + Sync + 'static) -> Self {
        Self { bits: AtomicU64::new(0), f: Some(Box::new(f)) }
    }

    pub fn get(&self) -> f64 {
        match &self.f {
            Some(f) => f(),
            None => f64::from_bits(self.bits.load(Ordering::Relaxed)),
        }
    }

    /// Panics for a gauge with a callback.
    pub fn set(&self, v: f64) {
        assert!(self.f.is_none(), "cannot call Set on gauge created with non-nil callback");
        self.bits.store(v.to_bits(), Ordering::Relaxed);
    }

    pub fn inc(&self) {
        self.add(1.0);
    }

    pub fn dec(&self) {
        self.add(-1.0);
    }

    /// Panics for a gauge with a callback.
    pub fn add(&self, v: f64) {
        assert!(self.f.is_none(), "cannot call Set on gauge created with non-nil callback");
        let _ = self.bits.try_update(Ordering::Relaxed, Ordering::Relaxed, |b| Some((f64::from_bits(b) + v).to_bits()));
    }

    pub(super) fn marshal_to(&self, name: &str, out: &mut String) {
        let _ = write!(out, "{name} ");
        super::write_float_or_int(out, self.get());
    }
}
