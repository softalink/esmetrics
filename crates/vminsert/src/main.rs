//! `vminsert` distributes the ingested data among the `vmstorage` nodes of a VictoriaMetrics cluster.
#[path = "../../victoria-metrics/src/allocator.rs"]
mod allocator;

fn main() {
    vminsert::run();
}
