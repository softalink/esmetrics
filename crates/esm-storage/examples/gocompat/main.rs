//! The Rust side of `gocompat/run.sh`: compatibility with parts and indexes written by Go, and benchmarks.
use std::path::PathBuf;

mod alloc;
mod bench;
mod data;
mod files;
mod index;
mod ingest;
mod storage;

fn main() {
    let dir = || PathBuf::from(std::env::var_os("GOCOMPAT_DIR").expect("GOCOMPAT_DIR must be set; use run.sh"));
    match std::env::args().nth(1).as_deref() {
        Some("write") => {
            files::write(&dir());
            index::write(&dir());
            storage::write(&dir());
        }
        Some("read") => {
            files::read(&dir());
            index::read(&dir());
        }
        Some("read-storage") => storage::read(&dir()),
        Some("bench") => bench::run(),
        Some("bench-index") => index::bench(&dir()),
        Some("bench-ingest") => ingest::run(&dir(), &std::env::args().nth(2).unwrap_or_default()),
        _ => panic!("usage: gocompat write|read|read-storage|bench|bench-index|bench-ingest"),
    }
}
