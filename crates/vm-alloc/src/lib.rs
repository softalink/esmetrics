//! The global allocator of the programs, and heap profiles from it.
#[cfg(unix)]
mod jemalloc;
#[cfg(windows)]
mod mimalloc;

#[cfg(unix)]
pub use jemalloc::heap_profile;
#[cfg(windows)]
pub use mimalloc::heap_profile;
