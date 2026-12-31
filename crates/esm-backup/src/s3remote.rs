//! `lib/backup/s3remote`: backups in S3 and in storages compatible with it.
//!
//! The requests are those which the AWS SDK for Go sends for the same calls.
use std::any::Any;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_http::awsapi::xml::Element;
use esm_http::client::Response;
use esm_http::tls::{CertPool, TlsConfig};
use esm_http::url::query_escape;
use esm_runtime::{infof, redact};

use crate::common::{DELETE_ALL_OBJECT_VERSIONS, OriginFs, Part, RemoteFs};
use crate::filepath::join;
use crate::fscommon::ignore_path;
use crate::net::{HttpClient, copy_body, read_body, read_chunk};
use crate::{Context, checksum};

mod api;
mod credentials;
mod shared_config;

use api::{Api, Endpoint, Operation, escape_key, get_bucket_region, is_error_code};
use credentials::Provider;
use shared_config::{Env, SharedConfig, get};

/// The size of the chunks in multipart uploads, as in the AWS SDK.
const UPLOAD_PART_SIZE: usize = 5 * 1024 * 1024;

const STORAGE_CLASSES: &[&str] = &[
    "STANDARD",
    "REDUCED_REDUNDANCY",
    "STANDARD_IA",
    "ONEZONE_IA",
    "INTELLIGENT_TIERING",
    "GLACIER",
    "DEEP_ARCHIVE",
    "OUTPOSTS",
    "GLACIER_IR",
    "SNOW",
    "EXPRESS_ONEZONE",
    "FSX_OPENZFS",
    "FSX_ONTAP",
    "AWS_BACKUP_WARM",
    "AWS_BACKUP_LOW_COST_WARM",
];
const OBJECT_ACLS: &[&str] = &[
    "private",
    "public-read",
    "public-read-write",
    "authenticated-read",
    "aws-exec-read",
    "bucket-owner-read",
    "bucket-owner-full-control",
];
const SSE_ALGORITHMS: &[&str] = &["AES256", "aws:fsx", "aws:backup", "aws:kms", "aws:kms:dsse"];

/// The settings of [`Fs`].
#[derive(Clone, Default)]
pub struct Options {
    /// Path to S3 credentials file.
    pub creds_file_path: String,
    /// Path to S3 configs file.
    pub config_file_path: String,
    /// S3 bucket to use.
    pub bucket: String,
    /// Directory in the bucket to write to.
    pub dir: String,
    /// Set for using S3-compatible endpoint such as MinIO etc.
    pub custom_endpoint: String,
    /// Force to use path style for s3.
    pub force_path_style: bool,
    /// Object Storage Class: <https://aws.amazon.com/s3/storage-classes/>
    pub storage_class: String,
    /// Checksum algorithm
    pub checksum_algorithm: String,
    /// The name of S3 config profile to use.
    pub profile_name: String,
    /// Whether to skip the verification of the TLS certificate.
    pub tls_insecure_skip_verify: bool,
    /// The encryption settings are used only with a key id.
    pub sse_kms_key_id: String,
    pub sse_algorithm: String,
    pub acl: String,
    /// Metadata to be set for uploaded objects.
    pub metadata: BTreeMap<String, String>,
    /// S3 tags to be set for uploaded objects.
    pub tags: BTreeMap<String, String>,
    /// Whether to skip tagging headers on object copy for S3-compatible storage that rejects them.
    pub skip_tagging_directive: bool,
}

/// Filesystem for backups in S3.
pub struct Fs {
    options: Options,
    /// `options.dir` without leading slashes and with a trailing one.
    dir: String,
    /// The tags in the format of the `x-amz-tagging` header.
    tags: String,
    api: Api,
}

impl std::fmt::Display for Fs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "S3{{bucket: {:?}, dir: {:?}}}", self.options.bucket, self.dir)
    }
}

/// Checks that `v` is empty or one of `values`.
fn validate(what: &str, v: &str, values: &[&str]) -> Result<()> {
    if v.is_empty() || values.contains(&v) {
        return Ok(());
    }
    bail!("unsupported S3 {what} {v:?}. Supported values: [{}]", values.join(" "))
}

fn validate_options(o: &Options) -> Result<()> {
    validate("storage class", &o.storage_class, STORAGE_CLASSES)?;
    validate("checksum algorithm", &o.checksum_algorithm, checksum::NAMES)?;
    if !o.checksum_algorithm.is_empty() && checksum::checksum(&o.checksum_algorithm, b"").is_none() {
        bail!("unknown checksum algorithm, {}", o.checksum_algorithm);
    }
    validate("object ACL", &o.acl, OBJECT_ACLS)?;
    validate("server-side algorithm", &o.sse_algorithm, SSE_ALGORITHMS)
}

impl Fs {
    /// Loads the config of AWS and determines the region of the bucket.
    ///
    /// The returned fs must be stopped when no long needed with `must_stop` call.
    pub fn new(ctx: &Context, options: Options) -> Result<Fs> {
        Self::with_env(ctx, options, &|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
    }

    fn with_env(ctx: &Context, options: Options, env: Env<'_>) -> Result<Fs> {
        let config = SharedConfig::load(&options.config_file_path, &options.creds_file_path, env);
        let explicit_profile = options.profile_name.as_str();
        let profile = match explicit_profile {
            "" => env("AWS_PROFILE").or_else(|| env("AWS_DEFAULT_PROFILE")).unwrap_or_else(|| "default".to_owned()),
            p if config.profile(p).is_none() => {
                bail!("cannot load S3 config: failed to get shared config profile, {p}")
            }
            p => p.to_owned(),
        };
        let setting = |names: &[&str], key: &str| {
            let from_config = || config.profile(&profile).map(|section| get(section, key).to_owned());
            names.iter().find_map(|name| env(name)).or_else(from_config).unwrap_or_default()
        };
        let mut region = setting(&["AWS_REGION", "AWS_DEFAULT_REGION"], "region");
        if region.is_empty() {
            region = "us-east-1".to_owned();
        }
        let mut tls = TlsConfig::default();
        tls.insecure_skip_verify = options.tls_insecure_skip_verify;
        let ca_bundle = setting(&["AWS_CA_BUNDLE"], "ca_bundle");
        if !ca_bundle.is_empty() {
            let pem = std::fs::read(&ca_bundle)
                .with_context(|| format!("cannot load S3 config: failed to open AWS_CA_BUNDLE {ca_bundle:?}"))?;
            let pool = CertPool::from_pem(&pem)
                .ok_or_else(|| anyhow!("cannot load S3 config: failed to load custom CA bundle PEM file"))?;
            tls.root_cas = Some(Arc::new(pool));
        }
        let ctx = ctx.child();
        let http = HttpClient::new(&ctx, "vmbackup_s3_client", tls);
        let credentials = Provider::new(http.clone(), &config, explicit_profile, &profile, &region, env)
            .context("cannot load S3 config")?;
        validate_options(&options)?;

        let bucket = &options.bucket;
        let endpoint = if options.custom_endpoint.is_empty() {
            let custom = setting(&["AWS_ENDPOINT_URL_S3", "AWS_ENDPOINT_URL"], "endpoint_url");
            let endpoint = Endpoint::new(bucket, &region, &custom, false)?;
            let found = get_bucket_region(&http, &endpoint)
                .with_context(|| format!("cannot determine region for bucket {bucket:?}"))?;
            region = found.unwrap_or(region);
            infof!("bucket {:?} is stored at region {:?}; switching to this region", bucket, region);
            Endpoint::new(bucket, &region, &custom, false)?
        } else {
            infof!("Using provided custom S3 endpoint: {:?}", redact::url(&options.custom_endpoint));
            Endpoint::new(bucket, &region, &options.custom_endpoint, options.force_path_style)?
        };
        let dir = format!("{}/", options.dir.trim_start_matches('/').trim_end_matches('/'));
        let tags = options.tags.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");
        Ok(Fs {
            dir,
            tags,
            api: Api { http, credentials, endpoint, region, backoff_unit: Duration::from_secs(1) },
            options,
        })
    }

    fn path(&self, p: &Part) -> String {
        p.remote_path(&self.dir)
    }

    /// Returns the md5 sum from `etag`, or an empty one if `etag` isn't an md5 sum.
    fn etag_to_md5(&self, etag: &str) -> Vec<u8> {
        if !self.options.sse_kms_key_id.is_empty() {
            // ETags of SSE-KMS objects aren't md5 sums. See https://docs.aws.amazon.com/AmazonS3/latest/API/API_Object.html
            return Vec::new();
        }
        let etag = etag.trim_matches('"');
        if etag.len() != 32 || !etag.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Vec::new();
        }
        (0..16).filter_map(|i| u8::from_str_radix(&etag[2 * i..2 * i + 2], 16).ok()).collect()
    }

    /// The headers with the settings of a new object. The tags are added separately.
    fn object_headers(&self) -> Vec<(String, String)> {
        let o = &self.options;
        let mut headers: Vec<(String, String)> =
            o.metadata.iter().map(|(k, v)| (format!("X-Amz-Meta-{k}"), v.clone())).collect();
        let mut set = |name: &str, value: &str| {
            if !value.is_empty() {
                headers.push((name.to_owned(), value.to_owned()));
            }
        };
        set("X-Amz-Storage-Class", &o.storage_class);
        set("X-Amz-Acl", &o.acl);
        if !o.sse_kms_key_id.is_empty() {
            set("X-Amz-Server-Side-Encryption-Aws-Kms-Key-Id", &o.sse_kms_key_id);
            set("X-Amz-Server-Side-Encryption", &o.sse_algorithm);
        }
        headers
    }

    /// The headers for `data` with its checksum, if there must be one. Also returns the checksum.
    fn data_headers(&self, data: &[u8]) -> (Vec<(String, String)>, String) {
        let mut headers = vec![("Content-Type".to_owned(), "application/octet-stream".to_owned())];
        let algorithm = &self.options.checksum_algorithm;
        let sum = checksum::checksum(algorithm, data).unwrap_or_default();
        if !sum.is_empty() {
            headers.push(("X-Amz-Sdk-Checksum-Algorithm".to_owned(), algorithm.clone()));
            headers.push((format!("X-Amz-Checksum-{algorithm}"), sum.clone()));
        }
        (headers, sum)
    }

    /// Uploads the data from `r` and returns its size. Small objects are uploaded by a single request, so that their
    /// ETag is the md5 sum.
    fn upload(&self, key: &str, r: &mut dyn Read) -> Result<u64> {
        let first = read_chunk(r, UPLOAD_PART_SIZE).context("read upload data failed")?;
        if first.len() == UPLOAD_PART_SIZE {
            return self.upload_multipart(key, first, r);
        }
        let size = first.len() as u64;
        let mut op = Operation::new("PutObject", "PUT", key);
        op.query = "x-id=PutObject".to_owned();
        op.headers = self.object_headers();
        op.headers.extend(self.data_headers(&first).0);
        if !self.tags.is_empty() {
            op.headers.push(("X-Amz-Tagging".to_owned(), self.tags.clone()));
        }
        op.body = Some(first.into());
        self.api.call_xml(&op)?;
        Ok(size)
    }

    fn upload_multipart(&self, key: &str, first: Vec<u8>, r: &mut dyn Read) -> Result<u64> {
        let mut op = Operation::new("CreateMultipartUpload", "POST", key);
        op.query = "uploads=".to_owned();
        op.headers = self.object_headers();
        if !self.options.checksum_algorithm.is_empty() {
            op.headers.push(("X-Amz-Checksum-Algorithm".to_owned(), self.options.checksum_algorithm.clone()));
        }
        if !self.tags.is_empty() {
            op.headers.push(("X-Amz-Tagging".to_owned(), self.tags.clone()));
        }
        let (_, root) = self.api.call_xml(&op)?;
        let shown_id = root.text_at(&["UploadId"]);
        if shown_id.is_empty() {
            bail!("missing UploadId in the response of CreateMultipartUpload");
        }
        let upload_id = query_escape(shown_id).replace('+', "%20");
        self.upload_parts(key, &upload_id, first, r).map_err(|e| {
            let mut op = Operation::new("AbortMultipartUpload", "DELETE", key);
            op.query = format!("uploadId={upload_id}&x-id=AbortMultipartUpload");
            // The error of the upload is more important.
            let _ = self.api.call_xml(&op);
            anyhow!("upload multipart failed, upload id: {shown_id}, cause: {e:#}")
        })
    }

    fn upload_parts(&self, key: &str, upload_id: &str, first: Vec<u8>, r: &mut dyn Read) -> Result<u64> {
        let mut completed = String::new();
        let (mut data, mut size, mut number) = (first, 0, 1);
        while !data.is_empty() {
            size += data.len() as u64;
            let is_last = data.len() < UPLOAD_PART_SIZE;
            let mut op = Operation::new("UploadPart", "PUT", key);
            op.query = format!("partNumber={number}&uploadId={upload_id}&x-id=UploadPart");
            let (headers, checksum) = self.data_headers(&data);
            op.headers = headers;
            op.body = Some(data.into());
            let (response, _) = self.api.call_xml(&op)?;
            let algorithm = &self.options.checksum_algorithm;
            let checksum = match checksum.as_str() {
                "" => String::new(),
                sum => format!("<Checksum{algorithm}>{sum}</Checksum{algorithm}>"),
            };
            let etag = escape_xml(response.headers.value("ETag"));
            completed.push_str(&format!("<Part>{checksum}<ETag>{etag}</ETag><PartNumber>{number}</PartNumber></Part>"));
            if is_last {
                break;
            }
            data = read_chunk(r, UPLOAD_PART_SIZE).context("read multipart upload data failed")?;
            number += 1;
        }
        let mut op = Operation::new("CompleteMultipartUpload", "POST", key);
        op.query = format!("uploadId={upload_id}");
        op.headers = vec![("Content-Type".to_owned(), "application/xml".to_owned())];
        let body = format!(
            r#"<CompleteMultipartUpload xmlns="http://s3.amazonaws.com/doc/2006-03-01/">{completed}</CompleteMultipartUpload>"#
        );
        op.body = Some(body.into_bytes().into());
        self.api.call_xml(&op)?;
        Ok(size)
    }

    fn get_object(&self, key: &str) -> Result<Response> {
        let mut op = Operation::new("GetObject", "GET", key);
        op.query = "x-id=GetObject".to_owned();
        self.api.call(&op)
    }

    fn delete(&self, path: &str) -> Result<()> {
        if *DELETE_ALL_OBJECT_VERSIONS.get() {
            self.delete_object_with_versions(path)
        } else {
            self.delete_object(path, "")
        }
    }

    /// Deletes the object at `path`: its latest version if `version_id` is empty.
    fn delete_object(&self, path: &str, version_id: &str) -> Result<()> {
        let mut op = Operation::new("DeleteObject", "DELETE", path);
        op.query = match version_id {
            "" => String::new(),
            id => format!("versionId={}&", query_escape(id).replace('+', "%20")),
        } + "x-id=DeleteObject";
        self.api.call_xml(&op).with_context(|| format!("cannot delete {path:?} at {self}"))?;
        Ok(())
    }

    /// Deletes the object at `path` and all its versions.
    fn delete_object_with_versions(&self, path: &str) -> Result<()> {
        let mut op = Operation::new("ListObjectVersions", "GET", "");
        op.query = format!("prefix={}&versions=", query_escape(path).replace('+', "%20"));
        let (_, root) =
            self.api.call_xml(&op).with_context(|| format!("cannot list versions for {path:?} at {self}"))?;
        for version in root.children_named("Version") {
            let key = version.text_at(&["Key"]);
            if key.is_empty() {
                // The request would delete the bucket.
                bail!("missing the key of a version in the listing for {path:?} at {self}");
            }
            self.delete_object(key, version.text_at(&["VersionId"]))?;
        }
        Ok(())
    }

    /// Adds the parts from a page of a listing to `parts`.
    fn append_parts(&self, parts: &mut Vec<Part>, page: &Element) -> Result<()> {
        let dir = &self.dir;
        for object in page.children_named("Contents") {
            let file = object.text_at(&["Key"]);
            let Some(remote_path) = file.strip_prefix(dir) else {
                bail!("unexpected prefix for s3 key {file:?}; want {dir:?}");
            };
            if ignore_path(file) {
                continue;
            }
            let Some(mut p) = Part::parse_from_remote_path(remote_path) else {
                infof!("skipping unknown object {:?}", file);
                continue;
            };
            let size = object.text_at(&["Size"]);
            p.actual_size = size.parse().map_err(|_| anyhow!("cannot parse the size {size:?} of s3 key {file:?}"))?;
            p.md5 = self.etag_to_md5(object.text_at(&["ETag"]));
            parts.push(p);
        }
        Ok(())
    }
}

/// Escapes text like the XML encoder of the AWS SDK.
fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&#34;").replace('\'', "&#39;")
}

impl OriginFs for Fs {
    fn must_stop(&self) {
        self.api.http.ctx.cancel();
    }

    fn list_parts(&self) -> Result<Vec<Part>> {
        let mut parts = Vec::new();
        let mut token = String::new();
        loop {
            let mut op = Operation::new("ListObjectsV2", "GET", "");
            let escape = |s: &str| query_escape(s).replace('+', "%20");
            op.query = format!("list-type=2&prefix={}", escape(&self.dir));
            if !token.is_empty() {
                op.query = format!("continuation-token={}&{}", escape(&token), op.query);
            }
            let (_, page) = self.api.call_xml(&op).context("unexpected pagination error")?;
            if page.name.is_empty() {
                // It must not be taken for an empty backup.
                bail!("missing the listing in the response of the storage");
            }
            self.append_parts(&mut parts, &page)?;
            let next = page.text_at(&["NextContinuationToken"]);
            if page.text_at(&["IsTruncated"]) != "true" || next.is_empty() {
                return Ok(parts);
            }
            if next == token {
                bail!("unexpected pagination error: the storage returned the same page again");
            }
            next.clone_into(&mut token);
        }
    }

    fn as_remote(&self) -> Option<&dyn RemoteFs> {
        Some(self)
    }
}

impl RemoteFs for Fs {
    fn delete_part(&self, p: &Part) -> Result<()> {
        self.delete(&self.path(p))
    }

    fn remove_empty_dirs(&self) -> Result<()> {
        // S3 has no directories, so nothing to remove.
        Ok(())
    }

    fn copy_part(&self, src: &dyn OriginFs, p: &Part) -> Result<()> {
        let Some(src) = (src as &dyn Any).downcast_ref::<Fs>() else {
            bail!("cannot perform server-side copying from {src} to {self}: both of them must be S3");
        };
        let (src_path, dst_path) = (src.path(p), self.path(p));
        let copy_source = format!("/{}/{src_path}", src.options.bucket);
        let mut op = Operation::new("CopyObject", "PUT", &dst_path);
        op.query = "x-id=CopyObject".to_owned();
        op.headers = self.object_headers();
        let mut set = |name: &str, value: &str| op.headers.push((name.to_owned(), value.to_owned()));
        set("X-Amz-Copy-Source", &escape_key(&copy_source));
        set("X-Amz-Metadata-Directive", "REPLACE");
        // Copied objects get the configured tags instead of the source object tags.
        if !self.options.skip_tagging_directive {
            if !self.tags.is_empty() {
                set("X-Amz-Tagging", &self.tags);
            }
            set("X-Amz-Tagging-Directive", "REPLACE");
        }
        self.api
            .call_xml(&op)
            .with_context(|| format!("cannot copy {:?} from {src} to {self} (copySource {copy_source:?})", p.path))?;
        Ok(())
    }

    fn download_part(&self, p: &Part, w: &mut dyn Write) -> Result<()> {
        let path = self.path(p);
        let mut response = self
            .get_object(&path)
            .with_context(|| format!("cannot open {:?} at {self} (remote path {path:?})", p.path))?;
        let n = copy_body(&mut response.body, w)
            .with_context(|| format!("cannot download {:?} from at {self} (remote path {path:?})", p.path))?;
        if n != p.size {
            bail!("wrong data size downloaded from {:?} at {self}; got {n} bytes; want {} bytes", p.path, p.size);
        }
        Ok(())
    }

    fn upload_part(&self, p: &Part, r: &mut dyn Read) -> Result<()> {
        let path = self.path(p);
        let n = self
            .upload(&path, r)
            .with_context(|| format!("cannot upload data to {:?} at {self} (remote path {path:?})", p.path))?;
        if n != p.size {
            bail!("wrong data size uploaded to {:?} at {self}; got {n} bytes; want {} bytes", p.path, p.size);
        }
        Ok(())
    }

    /// Does nothing if the file doesn't exist.
    fn delete_file(&self, file_path: &str) -> Result<()> {
        // It looks like s3 may return `AccessDenied: Access Denied` instead of `NoSuchKey`
        // on an attempt to delete non-existing file.
        // so just check whether the file_path exists before deleting it.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/284 for details.
        if !self.has_file(file_path)? {
            return Ok(());
        }
        self.delete(&join(&self.dir, file_path))
    }

    /// The file is overwritten if it already exists.
    fn create_file(&self, file_path: &str, data: &[u8]) -> Result<()> {
        let path = join(&self.dir, file_path);
        self.upload(&path, &mut &data[..])
            .with_context(|| format!("cannot upload data to {file_path:?} at {self} (remote path {path:?})"))?;
        Ok(())
    }

    fn has_file(&self, file_path: &str) -> Result<bool> {
        let path = join(&self.dir, file_path);
        match self.get_object(&path) {
            Ok(_) => Ok(true),
            Err(e) if is_error_code(&e, "NoSuchKey") => Ok(false),
            Err(e) => Err(e.context(format!("cannot open {file_path:?} at {self} (remote path {path:?})"))),
        }
    }

    fn read_file(&self, file_path: &str) -> Result<Vec<u8>> {
        let path = join(&self.dir, file_path);
        let mut response = self
            .get_object(&path)
            .with_context(|| format!("cannot open {file_path:?} at {self} (remote path {path:?})"))?;
        read_body(&mut response).with_context(|| format!("cannot read {file_path:?} at {self} (remote path {path:?})"))
    }
}

#[cfg(test)]
mod tests;
