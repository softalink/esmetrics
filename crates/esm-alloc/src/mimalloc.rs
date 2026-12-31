//! jemalloc can't be built for MSVC with its crate.
use anyhow::{Result, bail};
use mimalloc::MiMalloc;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

/// Always fails: this allocator has no profiles.
pub fn heap_profile(_wait: &dyn Fn()) -> Result<Vec<u8>> {
    bail!("heap profiles aren't supported on Windows")
}
