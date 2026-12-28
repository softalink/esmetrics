//! `vmselect` executes queries over the data of a VictoriaMetrics cluster.

fn main() {
    vm_http::httpserver::set_heap_profiler(vm_alloc::heap_profile);
    vmselect::run();
}
