//! Reading rule files from paths and URLs.
use std::collections::BTreeMap;
use std::time::Instant;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_runtime::gofmt::{Quoted, format_duration};
use esm_runtime::redact;

use super::{LOGGER, fslocal, fsurl};

pub(super) enum Fs {
    Local(fslocal::Fs),
    Url(fsurl::Fs),
}

impl std::fmt::Display for Fs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fs::Local(fs) => fs.fmt(f),
            Fs::Url(fs) => fs.fmt(f),
        }
    }
}

impl Fs {
    pub fn new(origin: &str) -> Result<Fs> {
        let (scheme, path) = origin.split_once("://").unwrap_or(("fs", origin));
        if path.is_empty() {
            bail!("path cannot be empty");
        }
        match scheme {
            "fs" => Ok(Fs::Local(fslocal::Fs { pattern: path.to_owned() })),
            "http" | "https" => Ok(Fs::Url(fsurl::Fs { path: origin.to_owned() })),
            _ => bail!("unsupported scheme {}", Quoted(scheme)),
        }
    }

    fn init(&self) -> Result<()> {
        match self {
            Fs::Local(fs) => fs.init(),
            Fs::Url(fs) => fs.init(),
        }
    }

    fn list(&self) -> Result<Vec<String>> {
        match self {
            Fs::Local(fs) => fs.list(),
            Fs::Url(fs) => fs.list(),
        }
    }

    fn read(&self, files: &[String]) -> Result<BTreeMap<String, Vec<u8>>> {
        match self {
            Fs::Local(fs) => fs.read(files),
            Fs::Url(fs) => fs.read(files),
        }
    }
}

/// The contents of the files matching the patterns, by name. Paths and URLs may be mixed.
pub fn read_from_fs(paths: &[String]) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut result = BTreeMap::new();
    for path in paths {
        let shown = redact::url(path);
        let fs = Fs::new(path).with_context(|| format!("error while parsing path {}", Quoted(&shown)))?;
        fs.init().with_context(|| format!("error while initializing path {}", Quoted(&shown)))?;
        let fs_name = fs.to_string();
        let list = fs.list().map_err(|_| anyhow!("failed to list files from {}", Quoted(&fs_name)))?;
        LOGGER.infof(format_args!("found {} files to read from {}", list.len(), Quoted(&fs_name)));
        if list.is_empty() {
            continue;
        }
        let start = Instant::now();
        let files = fs.read(&list).with_context(|| format!("error while reading files from {}", Quoted(&fs_name)))?;
        LOGGER.infof(format_args!(
            "finished reading {} files in {} from {}",
            list.len(),
            format_duration(start.elapsed()),
            Quoted(&fs_name)
        ));
        for (name, data) in files {
            if result.contains_key(&name) {
                let name = redact::url(&name);
                bail!("duplicate found for file name {}: file names must be unique", Quoted(&name));
            }
            result.insert(name, data);
        }
    }
    Ok(result)
}
