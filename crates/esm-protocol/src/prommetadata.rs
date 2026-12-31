//! `lib/prommetadata`: whether metric metadata is processed.
use std::sync::atomic::{AtomicU8, Ordering};

use esm_runtime::flag;

flag!(ENABLE_METADATA: bool, "enableMetadata", true,
    "Whether to enable metadata processing for metrics scraped from targets, received via VictoriaMetrics remote write, \
     Prometheus remote write v1 or OpenTelemetry protocol. See also remoteWrite.maxMetadataPerBlock");

/// 0 means the flag value; 1 and 2 override it with false and true.
static OVERRIDE: AtomicU8 = AtomicU8::new(0);

pub fn is_enabled() -> bool {
    match OVERRIDE.load(Ordering::Relaxed) {
        0 => *ENABLE_METADATA.get(),
        v => v == 2,
    }
}

/// Overrides the flag, for tests; returns the previous setting.
pub fn set_enabled(v: bool) -> bool {
    let prev = is_enabled();
    OVERRIDE.store(if v { 2 } else { 1 }, Ordering::Relaxed);
    prev
}
