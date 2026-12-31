//! `esselect` executes queries over the data of a VictoriaMetrics cluster.

fn main() {
    esm_http::httpserver::set_heap_profiler(esm_alloc::heap_profile);
    esselect::run();
}
