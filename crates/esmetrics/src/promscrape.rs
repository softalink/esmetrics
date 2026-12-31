//! The seam between the binary and `lib/promscrape`: [`Promscrape`] over `esm-promscrape`,
//! which owns the `-promscrape.*` flags and pushes its data to [`esm_app_insert::prompush::push`].
use std::sync::Arc;

use anyhow::Result;
use esm_app_insert::{Promscrape, StartPromscrape};
use esm_http::httpserver::{Request, ResponseWriter};

/// `promscrape.IsDryRun`: whether `-promscrape.config.dryRun` is set.
pub fn is_dry_run() -> bool {
    esm_promscrape::is_dry_run()
}

/// `promscrape.CheckConfig`: checks `-promscrape.config`.
pub fn check_config() -> Result<()> {
    esm_promscrape::check_config()
}

/// `promscrape.Init`: called once the storage accepts data. As in Go it runs without
/// `-promscrape.config` too, so that the target pages are served.
pub fn starter() -> Option<StartPromscrape> {
    Some(Box::new(|| {
        esm_promscrape::init(Arc::new(|_, wr| esm_app_insert::prompush::push(wr)));
        Arc::new(Scraper)
    }))
}

struct Scraper;

// A failure to write a page means that the client is gone.
impl Promscrape for Scraper {
    fn pending_scrape_configs(&self) -> i64 {
        esm_promscrape::pending_scrape_configs().into()
    }

    fn write_human_readable_targets_status(&self, w: &mut ResponseWriter, r: &mut Request) {
        let _ = esm_promscrape::write_human_readable_targets_status(w, r);
    }

    fn write_service_discovery(&self, w: &mut ResponseWriter, r: &mut Request) {
        let _ = esm_promscrape::write_service_discovery(w, r);
    }

    fn write_api_v1_targets(&self, w: &mut ResponseWriter, state: &str, scrape_pool: &str) {
        let _ = esm_promscrape::write_api_v1_targets(w, state, scrape_pool);
    }

    fn write_target_response(&self, w: &mut ResponseWriter, r: &mut Request) -> Result<()> {
        esm_promscrape::write_target_response(w, r)
    }

    fn write_config_data(&self, dst: &mut Vec<u8>) {
        let _ = esm_promscrape::write_config_data(dst);
    }

    fn stop(&self) {
        esm_promscrape::stop();
    }
}
