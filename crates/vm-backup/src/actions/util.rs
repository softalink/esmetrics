//! Creation of remote filesystems and helpers of the actions.
use std::time::Duration;

use anyhow::{Result, bail};
use vm_runtime::gofmt::format_duration;
use vm_util::formatutil::humanize_bytes;

use crate::common::{Part, RemoteFs};
use crate::filepath::clean;
use crate::{Context, fsremote};

pub(super) fn get_parts_size(parts: &[Part]) -> u64 {
    parts.iter().map(|p| p.size).fold(0, u64::wrapping_add)
}

/// Rejects parts that would escape `dir` via `..`.
///
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/security/advisories/GHSA-pmpp-45mf-4rc3>
pub(super) fn check_parts_inside_dir(dir: &str, parts: &[Part]) -> Result<()> {
    for p in parts {
        if !p.is_local_path_inside_dir(dir) {
            bail!("refusing to write part {:?} outside destination directory {dir:?}", p.path);
        }
    }
    Ok(())
}

/// The progress of a transfer of `total` bytes with `n` of them done, for the log.
pub(super) struct Progress {
    pub done: String,
    pub total: String,
    pub percent: f64,
    pub elapsed: String,
    pub eta: String,
}

impl Progress {
    /// `None` if the operation was canceled immediately.
    pub fn new(n: u64, total: u64, elapsed: Duration) -> Option<Progress> {
        if elapsed.is_zero() {
            return None;
        }
        let speed = n as f64 / elapsed.as_secs_f64();
        let seconds = total as f64 / speed;
        // Nothing is known before the first byte. Go shows zero then, too.
        let estimated_total = if seconds.is_finite() { seconds as u64 } else { 0 };
        Some(Progress {
            done: humanize_bytes(n as f64),
            total: humanize_bytes(total as f64),
            percent: 100.0 * n as f64 / total as f64,
            elapsed: format_duration(elapsed),
            eta: format_duration(Duration::from_secs(estimated_total).saturating_sub(elapsed)),
        })
    }
}

/// Returns new remote fs from the given `path`.
pub fn new_remote_fs(_ctx: &Context, path: &str) -> Result<Box<dyn RemoteFs>> {
    if path.is_empty() {
        bail!("path cannot be empty");
    }
    let Some((scheme, dir)) = path.split_once("://") else {
        bail!("missing scheme in path {path:?}. Supported schemes: `gs://`, `s3://`, `azblob://`, `fs://`");
    };
    match scheme {
        "fs" => {
            if !dir.starts_with('/') {
                bail!("dir must be absolute; got {dir:?}");
            }
            Ok(Box::new(fsremote::Fs { dir: clean(dir) }))
        }
        _ => bail!("unsupported scheme {scheme:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_parts_inside_dir() {
        let f = |dir: &str, paths: &[&str], want_err: bool| {
            let parts: Vec<_> = paths.iter().map(|p| Part { path: (*p).to_owned(), ..Part::default() }).collect();
            let result = super::check_parts_inside_dir(dir, &parts);
            assert_eq!(result.is_err(), want_err, "{dir:?} {paths:?}: {result:?}");
        };
        f("/data/storage", &["data/file.bin", "indexdb/a/b"], false);
        f("/data/storage", &[], false);
        f("/data/storage", &["data/file.bin", "../../etc/cron.d/x"], true);
        f("/data/storage", &["src/data/../../../../home/user/escaped"], true);
    }

    #[test]
    fn progress_estimates_time() {
        let p = Progress::new(1024, 4096, Duration::from_secs(10)).unwrap();
        assert_eq!((p.done.as_str(), p.total.as_str(), p.percent), ("1ki", "4ki", 25.0));
        assert_eq!((p.elapsed.as_str(), p.eta.as_str()), ("10s", "30s"));
        assert_eq!(Progress::new(0, 4096, Duration::from_secs(10)).unwrap().eta, "0s");
        assert_eq!(Progress::new(0, 0, Duration::from_secs(10)).unwrap().eta, "0s");
    }
}
