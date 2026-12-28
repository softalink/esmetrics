//! `vmselect` executes queries over the data of a VictoriaMetrics cluster.
#[path = "../../victoria-metrics/src/allocator.rs"]
mod allocator;

fn main() {
    vmselect::run();
}
