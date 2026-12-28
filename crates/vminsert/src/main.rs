//! `vminsert` distributes the ingested data among the `vmstorage` nodes of a VictoriaMetrics cluster.

fn main() {
    vm_http::httpserver::set_heap_profiler(vm_alloc::heap_profile);
    vminsert::run();
}
