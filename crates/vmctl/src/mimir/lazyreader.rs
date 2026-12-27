//! Blocks which are fetched when they are needed.
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use parking_lot::Mutex;
use tempfile::TempDir;
use vm_backup::common::RemoteFs;

use super::Block;
use crate::tsdb::{self, Ulid};

/// A block in the storage. It is fetched to a temporary directory by [`open`](Self::open).
pub struct LazyBlockReader {
    id: Ulid,
    /// The number of chunks segments in the block.
    segments_num: i64,
    fs: Arc<dyn RemoteFs>,
    opened: Mutex<Option<Arc<Opened>>>,
}

/// A fetched block. Its files are removed when it is dropped.
pub struct Opened {
    pub block: tsdb::Block,
    _dir: TempDir,
}

impl LazyBlockReader {
    pub(super) fn new(block: &Block, fs: Arc<dyn RemoteFs>) -> Result<LazyBlockReader> {
        if block.segments_format != "1b6d" {
            bail!("unsupported segments format: {}", block.segments_format);
        }
        Ok(LazyBlockReader { id: block.id, segments_num: block.segments_num, fs, opened: Mutex::default() })
    }

    /// The id which Go shows in errors: it is read from the fetched block, so it is zero if this failed.
    pub fn shown_id(&self) -> Ulid {
        self.opened.lock().as_ref().map_or_else(Ulid::default, |o| o.block.meta().ulid)
    }

    /// Fetches the block unless this was done already.
    pub fn open(&self) -> Result<Arc<Opened>> {
        let mut opened = self.opened.lock();
        if let Some(opened) = &*opened {
            return Ok(Arc::clone(opened));
        }
        let new = Arc::new(self.fetch()?);
        *opened = Some(Arc::clone(&new));
        Ok(new)
    }

    /// Releases all the resources.
    pub fn close(&self) {
        *self.opened.lock() = None;
    }

    fn fetch(&self) -> Result<Opened> {
        let dir = tempfile::Builder::new().prefix(&self.id.to_string()).tempdir();
        let dir = dir.context("failed to create temp dir").context("failed to create temp dir")?;
        let path = dir.path();
        std::fs::create_dir(path.join("chunks")).context("failed to create temp dir")?;

        let meta = self.fetch_file("meta.json")?;
        write_file(path, "meta.json", &meta).context("failed to write meta file")?;
        let index = self.fetch_file("index").context("failed to fetch index file \"index\"")?;
        write_file(path, "index", &index)?;
        drop(index);
        for i in 1..=self.segments_num {
            // See https://github.com/grafana/mimir/blob/main/pkg/storage/tsdb/bucketindex/index.go#L32
            let name = format!("{i:06}");
            let chunk_path = format!("chunks/{name}");
            let chunk =
                self.fetch_file(&chunk_path).with_context(|| format!("failed to fetch chunk file: {name:?}"))?;
            write_file(path, &chunk_path, &chunk).with_context(|| format!("failed to write chunk file: {name:?}"))?;
        }
        let block = tsdb::Block::open(path, None).with_context(|| format!("failed to open block \"{}\"", self.id))?;
        Ok(Opened { block, _dir: dir })
    }

    fn fetch_file(&self, file_path: &str) -> Result<Vec<u8>> {
        let path = format!("{}/{file_path}", self.id);
        if !self.fs.has_file(&path)? {
            bail!("block meta {} not found", self.id);
        }
        self.fs.read_file(&path)
    }
}

fn write_file(dir: &Path, name: &str, data: &[u8]) -> Result<()> {
    let path = dir.join(name);
    std::fs::write(&path, data).with_context(|| format!("open {}", path.display()))
}
