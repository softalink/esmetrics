//! The storage with the blocks.
use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use esm_backup::common::RemoteFs;
use esm_backup::{Context, azremote, clean, fsremote, gcsremote, s3remote};
use esm_runtime::redact;

use super::Config;

/// The algorithms known to Go's `s3remote.StringToEncryptionAlgorithm`; others are errors.
fn split_bucket<'a>(dir: &'a str, what: &str) -> Result<(&'a str, &'a str)> {
    match dir.find('/') {
        Some(n) => Ok(dir.split_at(n)),
        None => bail!("missing directory on the {what} {dir:?}"),
    }
}

/// Returns the filesystem for the path in `cfg`.
pub fn new_remote_fs(ctx: &Context, cfg: &Config) -> Result<Arc<dyn RemoteFs>> {
    if cfg.path.is_empty() {
        bail!("path cannot be empty");
    }
    let Some((scheme, dir)) = cfg.path.split_once("://") else {
        let path = redact::url(&cfg.path);
        bail!("missing scheme in path {path:?}. Supported schemes: `gs://`, `s3://`, `azblob://`, `fs://`");
    };
    Ok(match scheme {
        "fs" => {
            if !esm_backup::is_abs(dir) {
                bail!("dir must be absolute; got {dir:?}");
            }
            Arc::new(fsremote::Fs { dir: clean(dir) })
        }
        "gcs" | "gs" => {
            let (bucket, dir) = split_bucket(dir, "gcs bucket")?;
            let fs = gcsremote::Fs::new(ctx, &cfg.creds_file_path, bucket, dir, BTreeMap::new());
            Arc::new(fs.context("cannot initialize connection to gcs")?)
        }
        "azblob" => {
            let (container, dir) = split_bucket(dir, "AZBlob container")?;
            let fs = azremote::Fs::new(ctx, container, dir, BTreeMap::new());
            Arc::new(fs.context("cannot initialize connection to AZBlob")?)
        }
        "s3" => {
            let (bucket, dir) = split_bucket(dir, "s3 bucket")?;
            let options = s3remote::Options {
                creds_file_path: cfg.creds_file_path.clone(),
                config_file_path: cfg.config_file_path.clone(),
                custom_endpoint: cfg.custom_s3_endpoint.clone(),
                tls_insecure_skip_verify: cfg.s3_tls_insecure_skip_verify,
                force_path_style: cfg.s3_force_path_style,
                profile_name: cfg.config_profile.clone(),
                bucket: bucket.to_owned(),
                dir: dir.to_owned(),
                sse_kms_key_id: cfg.sse_kms_key_id.clone(),
                sse_algorithm: cfg.sse_algorithm.clone(),
                ..s3remote::Options::default()
            };
            Arc::new(s3remote::Fs::new(ctx, options).context("cannot initialize connection to s3")?)
        }
        _ => bail!("unsupported scheme {scheme:?}"),
    })
}
