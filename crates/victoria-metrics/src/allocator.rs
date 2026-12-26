//! The global allocator.
//!
//! glibc keeps memory freed by short-lived threads in per-thread arenas. On TSBS cpu-only with 4000 hosts it held
//! 389 MB of anonymous memory 15 s after the load, against 190 MB for jemalloc, and peaked at 611 MB against 437 MB.
use tikv_jemallocator::Jemalloc;

#[global_allocator]
static GLOBAL: Jemalloc = Jemalloc;

/// Built-in jemalloc options; the `MALLOC_CONF` environment variable overrides them.
///
/// Unused pages are returned to the OS after a second instead of the default ten, by a background thread, so that
/// memory freed by an idle process is returned too.
#[unsafe(export_name = "malloc_conf")]
static MALLOC_CONF: &[u8; 60] = b"background_thread:true,dirty_decay_ms:1000,muzzy_decay_ms:0\0";
