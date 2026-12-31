//! `esinsert` distributes the ingested data among the `vmstorage` nodes of a VictoriaMetrics cluster.

fn main() {
    esm_http::httpserver::set_heap_profiler(esm_alloc::heap_profile);
    esinsert::run();
}
