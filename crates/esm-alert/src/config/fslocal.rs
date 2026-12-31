//! `app/vmalert/config/fslocal`: files of the local file system.
use std::collections::BTreeMap;

use anyhow::{Context as _, Result};
use esm_runtime::gofmt::Quoted;

use crate::doublestar::filepath_glob;

pub struct Fs {
    /// Matches one or several files, such as `/usr/*/bin/ed`.
    pub pattern: String,
}

impl std::fmt::Display for Fs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Local FS{{MatchPattern: {}}}", Quoted(&self.pattern))
    }
}

impl Fs {
    /// Checks the pattern.
    pub fn init(&self) -> Result<()> {
        filepath_glob(&self.pattern).map(|_| ())
    }

    /// The names of the files which [`read`](Self::read) can read.
    pub fn list(&self) -> Result<Vec<String>> {
        filepath_glob(&self.pattern).with_context(|| format!("error while matching files via pattern {}", self.pattern))
    }

    /// The contents of the files by name.
    pub fn read(&self, files: &[String]) -> Result<BTreeMap<String, Vec<u8>>> {
        let read = |path: &String| {
            let data = std::fs::read(path).with_context(|| format!("error while reading file {}", Quoted(path)))?;
            Ok((path.clone(), data))
        };
        files.iter().map(read).collect()
    }
}
