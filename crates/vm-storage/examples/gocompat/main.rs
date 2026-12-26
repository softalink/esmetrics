//! The Rust side of `gocompat/run.sh`: compatibility with parts written by Go, and benchmarks.
use std::path::PathBuf;

mod alloc;
mod bench;
mod data;
mod files;

fn main() {
    let dir = || PathBuf::from(std::env::var_os("GOCOMPAT_DIR").expect("GOCOMPAT_DIR must be set; use run.sh"));
    match std::env::args().nth(1).as_deref() {
        Some("write") => files::write(&dir()),
        Some("read") => files::read(&dir()),
        Some("bench") => bench::run(),
        _ => panic!("usage: gocompat write|read|bench"),
    }
}
