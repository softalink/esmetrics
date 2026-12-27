//! The vmauth binary.
use tikv_jemallocator::Jemalloc;

/// Every connection has a thread, and glibc keeps the memory freed by short-lived threads in per-thread arenas.
#[global_allocator]
static GLOBAL: Jemalloc = Jemalloc;

/// Returns unused pages to the OS after a second, as `victoria-metrics` does.
#[unsafe(export_name = "malloc_conf")]
static MALLOC_CONF: &[u8; 60] = b"background_thread:true,dirty_decay_ms:1000,muzzy_decay_ms:0\0";

fn main() {
    vmauth::vmauth::main();
}
