//! Port of `app/vmselect/graphite`: the Graphite render, metrics, tags and functions APIs.
//!
//! The app routes the HTTP paths to the `*_handler` functions, creating the query deadline
//! with [`query_deadline`] and calling [`Deadline::cancel`] when the client disconnects.
//! The storage side is [`GraphiteStorage`], which `app/vmselect/netstorage` implements.

mod aggr;
mod aggr_state;
mod args;
mod eval;
mod functions_api;
mod metrics_api;
mod names;
mod natural_compare;
mod render_api;
mod request;
mod series;
mod source;
mod storage;
mod tags_api;
#[cfg(test)]
mod test_storage;
mod time;
mod transform;

pub use esm_promql::searchutil::Deadline;
pub use functions_api::{function_details_handler, functions_handler};
pub use metrics_api::{metrics_expand_handler, metrics_find_handler, metrics_index_handler};
pub use render_api::render_handler;
pub use request::query_deadline;
pub use storage::{GraphiteStorage, MetricNameRow};
pub use tags_api::{
    tag_values_handler, tags_auto_complete_tags_handler, tags_auto_complete_values_handler, tags_del_series_handler,
    tags_find_series_handler, tags_handler, tags_tag_multi_series_handler, tags_tag_series_handler,
};

macro_rules! request_duration {
    ($ident:ident, $path:literal) => {
        pub(crate) static $ident: std::sync::LazyLock<std::sync::Arc<esm_runtime::metrics::Summary>> =
            std::sync::LazyLock::new(|| {
                esm_runtime::metrics::get_or_create_summary_ext(
                    concat!("vm_request_duration_seconds{path=\"", $path, "\"}"),
                    std::time::Duration::from_secs(5 * 60),
                    &[0.5, 0.9, 0.97, 0.99, 1.0],
                )
            });
        inventory::submit! { esm_runtime::metrics::Init(|| { std::sync::LazyLock::force(&$ident); }) }
    };
}
pub(crate) use request_duration;
