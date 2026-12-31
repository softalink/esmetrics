//! `lib/promscrape`: scraping of Prometheus targets.
//!
//! The crate root is the Go package `lib/promscrape`; [`discoveryutil`] and [`discovery`] keep
//! their Go paths. There is no `statconn` module: the connection metrics come from
//! `esm_http::netutil::new_stat_dial_func`.

mod client;
mod cluster;
mod config;
pub mod discovery;
pub mod discoveryutil;
mod flags;
mod glob;
mod redact;
#[cfg(test)]
mod regression_tests;
mod relabel_debug;
mod scheduler;
mod scraper;
mod scrapework;
mod targetstatus;
mod yamlconv;

#[cfg(test)]
mod promscrape;

pub use config::{check_config, is_dry_run, relabel_configs};
pub use relabel_debug::{write_metric_relabel_debug, write_target_relabel_debug};
pub use scraper::{init, pending_scrape_configs, stop, write_config_data};
pub use scrapework::{PushDataFn, ScrapeWork};
pub use targetstatus::{
    write_api_v1_targets, write_human_readable_targets_status, write_service_discovery, write_target_response,
};
