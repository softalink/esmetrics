//! The seam between the binary and `lib/promscrape`: [`Promscrape`] over `vm-promscrape`,
//! which owns the `-promscrape.*` flags and pushes its data to [`vm_app_insert::prompush::push`].
use std::sync::Arc;

use anyhow::Result;
use vm_app_insert::{Promscrape, StartPromscrape};
use vm_http::httpserver::{Request, ResponseWriter};

/// `promscrape.IsDryRun`: whether `-promscrape.config.dryRun` is set.
pub fn is_dry_run() -> bool {
    vm_promscrape::is_dry_run()
}

/// `promscrape.CheckConfig`: checks `-promscrape.config`.
pub fn check_config() -> Result<()> {
    vm_promscrape::check_config()
}

/// `promscrape.Init`: called once the storage accepts data. As in Go it runs without
/// `-promscrape.config` too, so that the target pages are served.
pub fn starter() -> Option<StartPromscrape> {
    Some(Box::new(|| {
        vm_promscrape::init(Arc::new(|_, wr| vm_app_insert::prompush::push(wr)));
        Arc::new(Scraper)
    }))
}

struct Scraper;

// A failure to write a page means that the client is gone.
impl Promscrape for Scraper {
    fn pending_scrape_configs(&self) -> i64 {
        vm_promscrape::pending_scrape_configs().into()
    }

    fn write_human_readable_targets_status(&self, w: &mut ResponseWriter, r: &mut Request) {
        let _ = vm_promscrape::write_human_readable_targets_status(w, r);
    }

    fn write_service_discovery(&self, w: &mut ResponseWriter, r: &mut Request) {
        let _ = vm_promscrape::write_service_discovery(w, r);
    }

    fn write_api_v1_targets(&self, w: &mut ResponseWriter, state: &str, scrape_pool: &str) {
        let _ = vm_promscrape::write_api_v1_targets(w, state, scrape_pool);
    }

    fn write_target_response(&self, w: &mut ResponseWriter, r: &mut Request) -> Result<()> {
        vm_promscrape::write_target_response(w, r)
    }

    fn write_config_data(&self, dst: &mut Vec<u8>) {
        let _ = vm_promscrape::write_config_data(dst);
    }

    fn stop(&self) {
        vm_promscrape::stop();
    }
}
