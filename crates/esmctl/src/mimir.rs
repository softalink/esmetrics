//! `app/vmctl/mimir`: reads blocks from the storage of Mimir.
mod lazyreader;
mod remotefs;

use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_backup::Context;
use esm_backup::common::RemoteFs;
use esm_runtime::redact;
use flate2::read::MultiGzDecoder;
use serde::Deserialize;

use crate::esmctlutil::parse_time;
use crate::json::{self, null_to_default};
use crate::logf;
use crate::prometheus::Filter;
use crate::tsdb::Ulid;
pub use lazyreader::LazyBlockReader;

const BUCKET_INDEX: &str = "bucket-index.json.gz";

/// A block in the index, whose format Mimir has from Cortex. See
/// <https://github.com/cortexproject/cortex/blob/v1.11.0/pkg/storage/tsdb/bucketindex/index.go#L68>
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Block {
    #[serde(rename = "block_id")]
    id: Ulid,
    /// The time range of all the samples in milliseconds.
    min_time: i64,
    max_time: i64,
    /// The format and number of chunks segments in the block.
    segments_format: String,
    segments_num: i64,
}

/// All known blocks of a tenant. See <https://github.com/cortexproject/cortex/blob/v1.11.0/pkg/storage/tsdb/bucketindex/index.go#L31>
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Index {
    /// Partial blocks are excluded.
    #[serde(deserialize_with = "null_to_default")]
    blocks: Vec<Block>,
}

/// The params for reading blocks.
#[derive(Clone, Debug, Default)]
pub struct Config {
    /// Path to remote storage bucket.
    pub path: String,
    pub tenant_id: String,
    pub time_min: String,
    pub time_max: String,
    pub label: String,
    pub label_value: String,
    pub creds_file_path: String,
    pub config_file_path: String,
    pub config_profile: String,
    pub custom_s3_endpoint: String,
    pub s3_force_path_style: bool,
    pub s3_tls_insecure_skip_verify: bool,
    pub sse_kms_key_id: String,
    pub sse_algorithm: String,
}

/// Reads the blocks of a tenant.
pub struct Client {
    fs: Arc<dyn RemoteFs>,
    filter: Filter,
}

impl Client {
    pub fn new(ctx: &Context, mut cfg: Config) -> Result<Client> {
        if cfg.path.is_empty() {
            bail!("path cannot be empty");
        }
        if !cfg.tenant_id.is_empty() {
            cfg.path = format!("{}/{}", cfg.path, cfg.tenant_id);
        }
        let fs = remotefs::new_remote_fs(ctx, &cfg)
            .with_context(|| format!("cannot parse `-src`={:?}", redact::url(&cfg.path)))?;
        let min = parse_time(&cfg.time_min).context("failed to parse min time in filter")?.unix_millis();
        let max = parse_time(&cfg.time_max).context("failed to parse max time in filter")?.unix_millis();
        Ok(Client { fs, filter: Filter { min, max, label: cfg.label, label_value: cfg.label_value } })
    }

    /// Fetches the index of the blocks and filters them by the time range, but does not take into account label filters.
    pub fn explore(&self) -> Result<Vec<LazyBlockReader>> {
        logf!("Fetching blocks from remote storage");
        let index = self.fetch_index_file().context("failed to fetch index file")?;
        let blocks = index.blocks.into_iter().filter(|b| self.filter.in_range(b.min_time, b.max_time));
        let readers = blocks
            .map(|b| LazyBlockReader::new(&b, Arc::clone(&self.fs)).context("failed to create lazy block reader"));
        readers.collect()
    }

    pub fn filter(&self) -> &Filter {
        &self.filter
    }

    fn fetch_index_file(&self) -> Result<Index> {
        if !self.fs.has_file(BUCKET_INDEX)? {
            bail!("bucket-index.json.gz not found");
        }
        let file = self.fs.read_file(BUCKET_INDEX).context("failed to read bucket index")?;
        if !file.starts_with(&[0x1f, 0x8b]) {
            return Err(anyhow!("gzip: invalid header").context("failed to create gzip reader"));
        }
        json::decode_first(MultiGzDecoder::new(&file[..])).context("failed to decode bucket index")
    }
}

#[cfg(test)]
mod tests;
