//! `lib/backup/fsnil`.
use anyhow::Result;

use crate::common::{OriginFs, Part};

/// Nil remote filesystem.
#[derive(Default)]
pub struct Fs;

impl std::fmt::Display for Fs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("fsnil")
    }
}

impl OriginFs for Fs {
    fn must_stop(&self) {}

    fn list_parts(&self) -> Result<Vec<Part>> {
        Ok(Vec::new())
    }
}
