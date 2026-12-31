//! What the insert routes need from `lib/promscrape`, which this crate doesn't depend on.
use esm_http::httpserver::{Request, ResponseWriter};

/// The running scraper of `-promscrape.config`. It pushes its data to [`crate::prompush::push`].
pub trait Promscrape: Send + Sync {
    /// `promscrape.PendingScrapeConfigs`: the configs whose targets aren't known yet.
    fn pending_scrape_configs(&self) -> i64;
    /// `WriteHumanReadableTargetsStatus`, for `/targets`.
    fn write_human_readable_targets_status(&self, w: &mut ResponseWriter, r: &mut Request);
    /// `WriteServiceDiscovery`, for `/service-discovery`.
    fn write_service_discovery(&self, w: &mut ResponseWriter, r: &mut Request);
    /// `WriteAPIV1Targets`, for `/api/v1/targets`. The content type is already set.
    fn write_api_v1_targets(&self, w: &mut ResponseWriter, state: &str, scrape_pool: &str);
    /// `WriteTargetResponse`, for `/target_response`.
    fn write_target_response(&self, w: &mut ResponseWriter, r: &mut Request) -> anyhow::Result<()>;
    /// `WriteConfigData`: the config with secrets masked, for `/config`.
    fn write_config_data(&self, dst: &mut Vec<u8>);
    /// `promscrape.Stop`. Nothing must be pushed after it returns.
    fn stop(&self);
}
