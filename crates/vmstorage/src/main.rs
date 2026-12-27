//! `vmstorage` stores the data of a VictoriaMetrics cluster.
#[path = "../../victoria-metrics/src/allocator.rs"]
mod allocator;

fn main() {
    vmstorage::run();
}
