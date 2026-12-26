//! The seam between the binary and `lib/promscrape`.
//!
//! The scraper isn't part of this build yet. To plug `vm-promscrape` in, implement
//! [`vm_app_insert::Promscrape`] on top of it here: nothing else in the binary depends on it.
//! It owns the `-promscrape.*` flags and pushes its data to [`vm_app_insert::prompush::push`].
use anyhow::Result;
use vm_app_insert::StartPromscrape;

/// `promscrape.IsDryRun`: whether `-promscrape.config.dryRun` is set.
pub fn is_dry_run() -> bool {
    false
}

/// `promscrape.CheckConfig`: checks `-promscrape.config`.
pub fn check_config() -> Result<()> {
    Ok(())
}

/// `promscrape.Init`: called once the storage accepts data.
pub fn starter() -> Option<StartPromscrape> {
    None
}
