//! Metrics which show up on the `/metrics` page before the first use, as Go's package-level ones.

/// Declares a static histogram.
macro_rules! histogram {
    ($vis:vis $ident:ident, $name:literal) => {
        $vis static $ident: std::sync::LazyLock<std::sync::Arc<esm_runtime::metrics::Histogram>> =
            std::sync::LazyLock::new(|| esm_runtime::metrics::get_or_create_histogram($name));
        esm_runtime::inventory::submit! { esm_runtime::metrics::Init(|| { std::sync::LazyLock::force(&$ident); }) }
    };
}
pub(crate) use histogram;

/// Declares a static summary.
macro_rules! summary {
    ($vis:vis $ident:ident, $name:expr) => {
        $vis static $ident: std::sync::LazyLock<std::sync::Arc<esm_runtime::metrics::Summary>> =
            std::sync::LazyLock::new(|| esm_runtime::metrics::get_or_create_summary($name));
        esm_runtime::inventory::submit! { esm_runtime::metrics::Init(|| { std::sync::LazyLock::force(&$ident); }) }
    };
}
pub(crate) use summary;
