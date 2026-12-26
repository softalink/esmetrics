//! The Rust side of `gocompat/run.sh`: compatibility with parts and indexes written by Go, and benchmarks.
use std::path::PathBuf;

mod alloc;
mod bench;
mod data;
mod files;
mod index;

fn main() {
    let dir = || PathBuf::from(std::env::var_os("GOCOMPAT_DIR").expect("GOCOMPAT_DIR must be set; use run.sh"));
    match std::env::args().nth(1).as_deref() {
        Some("write") => {
            files::write(&dir());
            index::write(&dir());
        }
        Some("read") => {
            files::read(&dir());
            index::read(&dir());
        }
        Some("bench") => bench::run(),
        Some("bench-index") => index::bench(&dir()),
        _ => panic!("usage: gocompat write|read|bench|bench-index"),
    }
}
