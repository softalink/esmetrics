//! Saving and loading. The directory holds `metadata.bin` with the number of chunks per bucket and
//! `data.N.bin` files with buckets in the snappy framing format.
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, anyhow, bail};

use super::bucket::{Bucket, MAX_BUCKET_SIZE, Map, new_chunk};
use super::{BUCKETS_COUNT, BigCounters, CHUNK_SIZE, Cache};

impl Cache {
    /// Atomically saves the cache to the directory `file_path` using a single thread.
    pub fn save_to_file(&self, file_path: impl AsRef<Path>) -> Result<()> {
        self.save_to_file_concurrent(file_path, 1)
    }

    /// Atomically saves the cache to the directory `file_path` using `concurrency` threads
    /// (all the available CPUs if zero). It may be called concurrently with other operations.
    pub fn save_to_file_concurrent(&self, file_path: impl AsRef<Path>, concurrency: usize) -> Result<()> {
        let file_path = file_path.as_ref();
        let dir = match file_path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir,
            _ => Path::new("."),
        };
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create dir {dir:?}"))?;

        // Save into a temporary directory, which is cleaned up on errors.
        let tmp_dir = tempfile::Builder::new()
            .prefix("fastcache.tmp.")
            .tempdir_in(dir)
            .with_context(|| format!("cannot create temporary dir inside {dir:?}"))?;
        let cpus = crate::available_cpus();
        let workers = if concurrency == 0 || concurrency > cpus { cpus } else { concurrency };
        self.save(tmp_dir.path(), workers)
            .with_context(|| format!("cannot save cache data to temporary dir {:?}", tmp_dir.path()))?;

        // Drop the old contents, since renaming onto a non-empty dir fails.
        replace_path(tmp_dir.path(), file_path)?;
        // The directory doesn't exist at its temporary path anymore.
        let _ = tmp_dir.keep();
        Ok(())
    }

    fn save(&self, dir: &Path, workers: usize) -> Result<()> {
        let max_bucket_chunks = self.buckets[0].inner.read().chunks.len() as u64;
        let metadata_path = dir.join("metadata.bin");
        std::fs::write(&metadata_path, max_bucket_chunks.to_le_bytes())
            .with_context(|| format!("cannot write maxBucketChunks={max_bucket_chunks} to {metadata_path:?}"))?;

        let next_bucket = AtomicUsize::new(0);
        std::thread::scope(|s| {
            let handles: Vec<_> = (0..workers)
                .map(|worker| {
                    let next_bucket = &next_bucket;
                    let data_path = dir.join(format!("data.{worker}.bin"));
                    s.spawn(move || self.save_buckets(&data_path, next_bucket))
                })
                .collect();
            handles.into_iter().try_for_each(|h| h.join().map_err(|_| anyhow!("a saving thread panicked"))?)
        })
    }

    fn save_buckets(&self, data_path: &Path, next_bucket: &AtomicUsize) -> Result<()> {
        let file = File::create(data_path).with_context(|| format!("cannot create {data_path:?}"))?;
        let mut w = snap::write::FrameEncoder::new(file);
        loop {
            let n = next_bucket.fetch_add(1, Ordering::Relaxed);
            let Some(bucket) = self.buckets.get(n) else {
                break;
            };
            write_u64(&mut w, n as u64)
                .and_then(|()| save_bucket(bucket, &mut w))
                .with_context(|| format!("cannot save bucket[{n}] to {data_path:?}"))?;
        }
        w.flush().with_context(|| format!("cannot close snappy.Writer for {data_path:?}"))
    }

    /// Loads the cache saved by `save_to_file*`.
    pub fn load_from_file(file_path: impl AsRef<Path>) -> Result<Self> {
        load(file_path.as_ref(), 0)
    }

    /// Like [`Cache::load_from_file`], but fails if the stored capacity differs from `max_bytes`.
    pub fn load_from_file_max_bytes(file_path: impl AsRef<Path>, max_bytes: usize) -> Result<Self> {
        load(file_path.as_ref(), max_bytes)
    }

    /// Loads the cache, or creates a new one with `max_bytes` capacity on error.
    pub fn load_from_file_or_new(file_path: impl AsRef<Path>, max_bytes: usize) -> Self {
        load(file_path.as_ref(), max_bytes).unwrap_or_else(|_| Self::new(max_bytes))
    }
}

/// Moves the directory `from` over `to`.
fn replace_path(from: &Path, to: &Path) -> Result<()> {
    remove_old(to).with_context(|| format!("cannot remove old contents at {to:?}"))?;
    std::fs::rename(from, to).with_context(|| format!("cannot move temporary dir {from:?} to {to:?}"))
}

/// Go's `os.RemoveAll` of the previously saved cache; a missing path is fine.
fn remove_old(path: &Path) -> io::Result<()> {
    let res = match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(err) => Err(err),
    };
    match res {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        res => res,
    }
}

fn save_bucket(bucket: &Bucket, w: &mut impl Write) -> io::Result<()> {
    bucket.inner.write().clean();

    let b = bucket.inner.read();
    let chunks_len = b.chunks.iter().take_while(|c| c.is_some()).count();
    let mut kvs = Vec::with_capacity(16 * b.m.len());
    for (k, v) in &b.m {
        kvs.extend_from_slice(&k.to_le_bytes());
        kvs.extend_from_slice(&v.to_le_bytes());
    }
    write_u64(w, b.idx)?;
    write_u64(w, b.generation)?;
    write_u64(w, b.m.len() as u64)?;
    w.write_all(&kvs)?;
    write_u64(w, chunks_len as u64)?;
    for chunk in b.chunks.iter().map_while(Option::as_deref) {
        w.write_all(chunk)?;
    }
    Ok(())
}

fn write_u64(w: &mut impl Write, u: u64) -> io::Result<()> {
    w.write_all(&u.to_le_bytes())
}

fn read_u64(r: &mut impl Read) -> io::Result<u64> {
    let mut buf = [0; 8];
    r.read_exact(&mut buf)?;
    Ok(u64::from_le_bytes(buf))
}

fn load_metadata(dir: &Path) -> Result<u64> {
    let path = dir.join("metadata.bin");
    let mut file = File::open(&path).with_context(|| format!("cannot open {path:?}"))?;
    let max_bucket_chunks =
        read_u64(&mut file).with_context(|| format!("cannot read maxBucketChunks from {path:?}"))?;
    if max_bucket_chunks == 0 {
        bail!("invalid maxBucketChunks=0 read from {path:?}");
    }
    if max_bucket_chunks >= MAX_BUCKET_SIZE / CHUNK_SIZE as u64 {
        bail!("too big maxBucketChunks={max_bucket_chunks} read from {path:?}");
    }
    Ok(max_bucket_chunks)
}

/// Matches `data.\d+.bin`.
fn is_data_file(name: &str) -> bool {
    name.strip_prefix("data.")
        .and_then(|s| s.strip_suffix(".bin"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
}

fn load(file_path: &Path, max_bytes: usize) -> Result<Cache> {
    let max_bucket_chunks = load_metadata(file_path)?;
    if max_bytes > 0 {
        let max_bucket_bytes = (max_bytes as u64).div_ceil(BUCKETS_COUNT as u64);
        let expected = max_bucket_bytes.div_ceil(CHUNK_SIZE as u64);
        if max_bucket_chunks != expected {
            bail!(
                "cache file {} contains unexpected number of bucket chunks; got {max_bucket_chunks}; want {expected}",
                file_path.display()
            );
        }
    }

    let mut data_paths = Vec::new();
    for entry in std::fs::read_dir(file_path).with_context(|| format!("cannot open {file_path:?}"))? {
        let entry = entry.with_context(|| format!("cannot read files from {file_path:?}"))?;
        let is_dir = entry.file_type().with_context(|| format!("cannot stat {:?}", entry.path()))?.is_dir();
        if !is_dir && entry.file_name().to_str().is_some_and(is_data_file) {
            data_paths.push(entry.path());
        }
    }

    let buckets: Box<[Bucket]> = (0..BUCKETS_COUNT).map(|_| Bucket::default()).collect();
    std::thread::scope(|s| {
        let handles: Vec<_> = data_paths
            .iter()
            .map(|path| {
                let buckets = &buckets;
                s.spawn(move || load_buckets(buckets, path, max_bucket_chunks))
            })
            .collect();
        handles.into_iter().try_for_each(|h| h.join().map_err(|_| anyhow!("a loading thread panicked"))?)
    })?;
    // Initialize the buckets missing due to incomplete files: the rest of them are still valid.
    for bucket in &buckets {
        let mut b = bucket.inner.write();
        if b.chunks.is_empty() {
            b.chunks.resize_with(max_bucket_chunks as usize, || None);
        }
    }
    Ok(Cache { buckets, big_stats: BigCounters::default() })
}

fn load_buckets(buckets: &[Bucket], data_path: &Path, max_chunks: u64) -> Result<()> {
    let file = File::open(data_path).with_context(|| format!("cannot open {data_path:?}"))?;
    let mut r = snap::read::FrameDecoder::new(file);
    loop {
        let n = match read_u64(&mut r) {
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(err) => return Err(err).with_context(|| format!("cannot read bucketNum from {data_path:?}")),
        };
        let Some(bucket) = usize::try_from(n).ok().and_then(|n| buckets.get(n)) else {
            bail!("unexpected bucketNum read from {data_path:?}: {n}; must be smaller than {}", buckets.len());
        };
        load_bucket(bucket, &mut r, max_chunks)
            .with_context(|| format!("cannot load bucket[{n}] from {data_path:?}"))?;
    }
}

fn load_bucket(bucket: &Bucket, r: &mut impl Read, max_chunks: u64) -> Result<()> {
    let idx = read_u64(r).context("cannot read b.idx")?;
    let generation = read_u64(r).context("cannot read b.gen")?;
    let entries = read_u64(r).context("cannot read len(b.m)")?;
    let kvs_len = entries.checked_mul(16).context("too big len(b.m)")?;
    // Read through `take`, so a corrupted length cannot cause a huge upfront allocation.
    let mut kvs = Vec::new();
    r.by_ref().take(kvs_len).read_to_end(&mut kvs).context("cannot read b.m")?;
    if kvs.len() as u64 != kvs_len {
        bail!("cannot read b.m: unexpected end of file");
    }
    let mut m = Map::with_capacity_and_hasher(entries as usize, Default::default());
    for kv in kvs.as_chunks::<16>().0 {
        let kv = u128::from_le_bytes(*kv);
        m.insert(kv as u64, (kv >> 64) as u64);
    }

    let chunks_len = read_u64(r).context("cannot read len(b.chunks)")?;
    if chunks_len > max_chunks {
        bail!("chunksLen={chunks_len} cannot exceed maxChunks={max_chunks}");
    }
    let curr_chunk_idx = idx / CHUNK_SIZE as u64;
    if curr_chunk_idx > 0 && curr_chunk_idx >= chunks_len {
        bail!("too big bIdx={idx}; should be smaller than {}", chunks_len * CHUNK_SIZE as u64);
    }
    let mut chunks = Vec::new();
    chunks.resize_with(max_chunks as usize, || None);
    for (i, slot) in chunks.iter_mut().take(chunks_len as usize).enumerate() {
        let mut chunk = new_chunk();
        r.read_exact(&mut chunk[..]).with_context(|| format!("cannot read b.chunks[{i}]"))?;
        *slot = Some(chunk);
    }

    let mut b = bucket.inner.write();
    b.chunks = chunks;
    b.m = m;
    b.idx = idx;
    b.generation = generation;
    Ok(())
}
