//! Creation of remote filesystems and helpers of the actions.
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_runtime::flag;
use esm_runtime::flagutil::parse_json_map;
use esm_runtime::gofmt::format_duration;
use esm_util::formatutil::humanize_bytes;

use crate::common::{Part, RemoteFs};
use crate::filepath::{clean, is_abs};
use crate::{Context, azremote, fsremote, gcsremote, s3remote};

flag!(OBJECT_METADATA: String, "objectMetadata", String::new(),
    "Metadata to be set for uploaded objects to object storage. Must be set in JSON format: {\"param1\":\"value1\",...,\"paramN\":\"valueN\"}. Is ignored for local filesystem.");
flag!(CREDS_FILE_PATH: String, "credsFilePath", String::new(),
    "Path to file with GCS or S3 credentials. Credentials are loaded from default locations if not set.\nSee https://cloud.google.com/iam/docs/creating-managing-service-account-keys and https://docs.aws.amazon.com/general/latest/gr/aws-security-credentials.html");
flag!(CONFIG_FILE_PATH: String, "configFilePath", String::new(),
    "Path to file with S3 configs. Configs are loaded from default location if not set.\nSee https://docs.aws.amazon.com/general/latest/gr/aws-security-credentials.html");
flag!(CONFIG_PROFILE: String, "configProfile", String::new(),
    "Profile name for S3 configs. If no set, the value of the environment variable will be loaded (AWS_PROFILE or AWS_DEFAULT_PROFILE), or if both not set, DefaultSharedConfigProfile is used");
flag!(CUSTOM_S3_ENDPOINT: String, "customS3Endpoint", String::new(),
    "Custom S3 endpoint for use with S3-compatible storages (e.g. MinIO). S3 is used if not set");
flag!(S3_ACL: String, "s3ACL", String::new(),
    "ACL to be set for uploaded objects to S3. If not set, no ACL header is sent. Supported values are: private, public-read, public-read-write, authenticated-read, aws-exec-read, bucket-owner-read, bucket-owner-full-control, log-delivery-write.");
flag!(S3_FORCE_PATH_STYLE: bool, "s3ForcePathStyle", true,
    "Prefixing endpoint with bucket name when set false, true by default.");
flag!(S3_STORAGE_CLASS: String, "s3StorageClass", String::new(),
    "The Storage Class applied to objects uploaded to AWS S3. Supported values are: GLACIER, DEEP_ARCHIVE, GLACIER_IR, INTELLIGENT_TIERING, ONEZONE_IA, OUTPOSTS, REDUCED_REDUNDANCY, STANDARD, STANDARD_IA.\nSee https://docs.aws.amazon.com/AmazonS3/latest/userguide/storage-class-intro.html");
flag!(S3_CHECKSUM_ALGORITHM: String, "s3ChecksumAlgorithm", String::new(),
    "Objects integrity checksum algorithm which is applied while uploading objects to AWS S3. Supported values are: SHA256, SHA1, CRC32C, CRC32");
flag!(S3_SSE_KMS_KEY_ID: String, "s3SSEKMSKeyId", String::new(),
    "SSE KMS Key ID for use with S3-compatible storages.");
flag!(S3_SSE_ALGORITHM: String, "s3SSEAlgorithm", "aws:kms".into(),
    "SSE KMS Key Algorithm for use with S3-compatible storages.");
flag!(S3_TLS_INSECURE_SKIP_VERIFY: bool, "s3TLSInsecureSkipVerify", false,
    "Whether to skip TLS verification when connecting to the S3 endpoint.");
flag!(S3_SKIP_TAGGING_DIRECTIVE: bool, "s3SkipTaggingDirective", false,
    "Whether to skip the x-amz-tagging-directive and x-amz-tagging headers when copying objects. Enable it only for S3-compatible storage that rejects these headers.");
flag!(S3_TAGS: String, "s3ObjectTags", String::new(),
    "S3 tags to be set for uploaded objects. Must be set in JSON format: {\"param1\":\"value1\",...,\"paramN\":\"valueN\"}.");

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
pub fn new_remote_fs(ctx: &Context, path: &str) -> Result<Box<dyn RemoteFs>> {
    let metadata = OBJECT_METADATA.get();
    let metadata = parse_json_map(metadata)
        .map_err(|e| anyhow!("cannot parse s3 objectMetadata {metadata:?}: {e}"))?
        .unwrap_or_default();
    if path.is_empty() {
        bail!("path cannot be empty");
    }
    let Some((scheme, dir)) = path.split_once("://") else {
        bail!("missing scheme in path {path:?}. Supported schemes: `gs://`, `s3://`, `azblob://`, `fs://`");
    };
    match scheme {
        "fs" => {
            if !is_abs(dir) {
                bail!("dir must be absolute; got {dir:?}");
            }
            Ok(Box::new(fsremote::Fs { dir: clean(dir) }))
        }
        "gcs" | "gs" => {
            let (bucket, dir) =
                split_bucket(dir).with_context(|| format!("missing directory on the gcs bucket {dir:?}"))?;
            let fs = gcsremote::Fs::new(ctx, CREDS_FILE_PATH.get(), bucket, dir, metadata)
                .context("cannot initialize connection to gcs")?;
            Ok(Box::new(fs))
        }
        "azblob" => {
            let (container, dir) =
                split_bucket(dir).with_context(|| format!("missing directory on the AZBlob container {dir:?}"))?;
            let fs =
                azremote::Fs::new(ctx, container, dir, metadata).context("cannot initialize connection to AZBlob")?;
            Ok(Box::new(fs))
        }
        "s3" => {
            let (bucket, dir) =
                split_bucket(dir).with_context(|| format!("missing directory on the s3 bucket {dir:?}"))?;
            let tags = S3_TAGS.get();
            let tags = parse_json_map(tags).map_err(|e| anyhow!("cannot parse s3 tags {tags:?}: {e}"))?;
            let options = s3remote::Options {
                creds_file_path: CREDS_FILE_PATH.get().clone(),
                config_file_path: CONFIG_FILE_PATH.get().clone(),
                custom_endpoint: CUSTOM_S3_ENDPOINT.get().clone(),
                tls_insecure_skip_verify: *S3_TLS_INSECURE_SKIP_VERIFY.get(),
                storage_class: S3_STORAGE_CLASS.get().clone(),
                checksum_algorithm: S3_CHECKSUM_ALGORITHM.get().clone(),
                force_path_style: *S3_FORCE_PATH_STYLE.get(),
                acl: S3_ACL.get().clone(),
                sse_kms_key_id: S3_SSE_KMS_KEY_ID.get().clone(),
                sse_algorithm: S3_SSE_ALGORITHM.get().clone(),
                profile_name: CONFIG_PROFILE.get().clone(),
                bucket: bucket.to_owned(),
                dir: dir.to_owned(),
                metadata,
                tags: tags.unwrap_or_default(),
                skip_tagging_directive: *S3_SKIP_TAGGING_DIRECTIVE.get(),
            };
            let fs = s3remote::Fs::new(ctx, options).context("cannot initialize connection to s3")?;
            Ok(Box::new(fs))
        }
        _ => bail!("unsupported scheme {scheme:?}"),
    }
}

/// Splits `bucket/dir`; `None` if there is no directory.
fn split_bucket(path: &str) -> Option<(&str, &str)> {
    path.find('/').map(|n| path.split_at(n))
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
