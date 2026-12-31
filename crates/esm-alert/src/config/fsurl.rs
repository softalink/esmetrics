//! `app/vmalert/config/fsurl`: files behind URLs.
use std::collections::BTreeMap;

use anyhow::{Context as _, Result, bail};
use esm_http::client::Client;
use esm_http::url::Url;
use esm_runtime::gofmt::Quoted;
use esm_runtime::redact;

pub struct Fs {
    /// The URL to read.
    pub path: String,
}

impl std::fmt::Display for Fs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "URL {{Path: {}}}", Quoted(&redact::url(&self.path)))
    }
}

impl Fs {
    /// Checks the URL.
    pub fn init(&self) -> Result<()> {
        Url::parse(&self.path).map(|_| ())
    }

    /// The URL itself.
    pub fn list(&self) -> Result<Vec<String>> {
        Ok(vec![self.path.clone()])
    }

    /// The contents of the files by URL.
    pub fn read(&self, files: &[String]) -> Result<BTreeMap<String, Vec<u8>>> {
        let read = |path: &String| {
            let shown = redact::url(path);
            let resp =
                Client::default().get(path).with_context(|| format!("failed to read from {}", Quoted(&shown)))?;
            let status = resp.status;
            let data = resp.bytes();
            if status != 200 {
                let data = data.unwrap_or_default();
                let data = String::from_utf8_lossy(&data[..data.len().min(4 * 1024)]);
                bail!(
                    "unexpected status code when fetching {}: {status}, expecting 200; response: {}",
                    Quoted(&shown),
                    Quoted(&data)
                );
            }
            Ok((path.clone(), data.with_context(|| format!("cannot read {}", Quoted(&shown)))?))
        };
        files.iter().map(read).collect()
    }
}
