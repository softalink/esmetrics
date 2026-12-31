//! `lib/backup/azremote`: backups in Azure Blob Storage.
//!
//! The requests are those which the Azure SDK for Go sends for the same calls.
use std::any::Any;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use esm_http::awsapi::xml::{self, Element};
use esm_http::client::Response;
use esm_http::tls::TlsConfig;
use esm_http::url::{Url, query_escape};
use esm_runtime::{envtemplate, errorf};

use crate::Context;
use crate::common::{DELETE_ALL_OBJECT_VERSIONS, OriginFs, Part, RemoteFs};
use crate::filepath::join;
use crate::fscommon::ignore_path;
use crate::net::{CopyError, HttpClient, copy_with, read_body, read_chunk};

mod api;
mod auth;

use api::{Api, ResponseError};
use auth::Env;

/// Bigger blobs are uploaded in blocks of this size.
const BLOCK_SIZE: usize = 1024 * 1024;
/// The attempts to continue an interrupted download without getting any more data.
const MAX_DOWNLOAD_RETRIES: u32 = 3;

/// Filesystem for backups in Azure Blob Storage.
pub struct Fs {
    container: String,
    /// The directory without leading slashes and with a trailing one.
    dir: String,
    /// Metadata to be set for uploaded objects.
    metadata: BTreeMap<String, String>,
    api: Api,
    copy_poll_interval: Duration,
}

impl std::fmt::Display for Fs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AZBlob{{container: {:?}, dir: {:?}}}", self.container, self.dir)
    }
}

impl Fs {
    /// The returned fs must be stopped when no long needed with `must_stop` call.
    pub fn new(ctx: &Context, container: &str, dir: &str, metadata: BTreeMap<String, String>) -> Result<Fs> {
        let env = |name: &str| envtemplate::lookup_env(name).filter(|v| !v.is_empty()).map(str::to_owned);
        Self::with_env(ctx, container, dir, metadata, &env)
    }

    fn with_env(
        ctx: &Context,
        container: &str,
        dir: &str,
        metadata: BTreeMap<String, String>,
        env: Env<'_>,
    ) -> Result<Fs> {
        let http = HttpClient::new(&ctx.child(), "vmbackup_azblob_client", TlsConfig::default());
        let api = Api::new(http, container, env).context("failed to create AZBlob service client")?;
        Ok(Fs {
            container: container.to_owned(),
            dir: clean_directory(dir),
            metadata,
            api,
            copy_poll_interval: Duration::from_secs(5),
        })
    }

    fn path(&self, p: &Part) -> String {
        p.remote_path(&self.dir)
    }

    /// The URL of the blob at `path` for logs and errors, without the shared access signature.
    fn shown_url(&self, path: &str) -> String {
        self.api.url(path, "").redacted()
    }

    /// Sends a request whose response has the status `want` on success and no interesting body.
    fn call(
        &self,
        want: u16,
        method: &str,
        url: Url,
        headers: &[(&str, &str)],
        body: Option<Vec<u8>>,
    ) -> Result<Response> {
        let mut response = self.api.call(&[want], method, url, headers, body)?;
        // Reading it lets the connection be reused.
        let _ = read_body(&mut response);
        Ok(response)
    }

    /// Calls `f` for the blobs whose names start with `prefix`.
    fn list(&self, prefix: &str, args: &str, mut f: impl FnMut(&Element) -> Result<()>) -> Result<()> {
        let mut marker = String::new();
        loop {
            let mut query = format!("comp=list{args}");
            if !marker.is_empty() {
                query += &format!("&marker={}", query_escape(&marker));
            }
            query += &format!("&prefix={}&restype=container", query_escape(prefix));
            let mut response = self.api.call(&[200], "GET", self.api.url("", &query), &[], None)?;
            let page = xml::parse(&read_body(&mut response)?)?;
            for blob in page.find(&["Blobs"]).into_iter().flat_map(|blobs| blobs.children_named("Blob")) {
                f(blob)?;
            }
            match page.text_at(&["NextMarker"]) {
                "" => return Ok(()),
                next if next == marker => bail!("the storage returned the same page again"),
                next => next.clone_into(&mut marker),
            }
        }
    }

    fn append_part(&self, parts: &mut Vec<Part>, blob: &Element) -> Result<()> {
        let (file, dir) = (blob.text_at(&["Name"]), &self.dir);
        let Some(remote_path) = file.strip_prefix(dir) else {
            bail!("unexpected prefix for AZBlob key {file:?}; want {dir:?}");
        };
        if ignore_path(file) {
            return Ok(());
        }
        let Some(mut p) = Part::parse_from_remote_path(remote_path) else {
            errorf!("skipping unknown object {:?}", file);
            return Ok(());
        };
        let size = blob.text_at(&["Properties", "Content-Length"]);
        p.actual_size = size.parse().map_err(|_| anyhow!("cannot parse the size {size:?} of AZBlob key {file:?}"))?;
        // The checksum is only set for single-block uploads (i.e. <1MB), which is the case for parts.json files.
        let md5 = STANDARD.decode(blob.text_at(&["Properties", "Content-MD5"])).unwrap_or_default();
        if md5.len() == 16 {
            p.md5 = md5;
        }
        parts.push(p);
        Ok(())
    }

    /// Uploads `data` as the whole blob at `path`.
    fn put_blob(&self, path: &str, data: Vec<u8>) -> Result<()> {
        let headers = [("Content-Type", "application/octet-stream"), ("x-ms-blob-type", "BlockBlob")];
        self.call(201, "PUT", self.api.url(path, ""), &headers, Some(data)).map(drop)
    }

    /// Uploads the data from `r` and returns its size.
    fn upload(&self, path: &str, r: &mut dyn Read) -> Result<u64> {
        let mut block = read_chunk(r, BLOCK_SIZE)?;
        if block.len() < BLOCK_SIZE {
            let size = block.len() as u64;
            return self.put_blob(path, block).map(|()| size);
        }
        let upload_id = rand::random::<u128>().to_be_bytes();
        let mut block_list = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<BlockList>".to_owned();
        let (mut size, mut number) = (0, 0u32);
        while !block.is_empty() {
            size += block.len() as u64;
            // All the ids of a blob must have the same length.
            let id = STANDARD.encode([&upload_id[..], &number.to_be_bytes()].concat());
            let url = self.api.url(path, &format!("blockid={}&comp=block", query_escape(&id)));
            self.call(201, "PUT", url, &[("Content-Type", "application/octet-stream")], Some(block))?;
            block_list += &format!("<Latest>{id}</Latest>");
            number += 1;
            block = read_chunk(r, BLOCK_SIZE)?;
        }
        block_list += "</BlockList>";
        let url = self.api.url(path, "comp=blocklist");
        self.call(201, "PUT", url, &[("Content-Type", "application/xml")], Some(block_list.into_bytes()))?;
        Ok(size)
    }

    fn set_metadata(&self, path: &str) -> Result<()> {
        if self.metadata.is_empty() {
            return Ok(());
        }
        let headers: Vec<_> = self.metadata.iter().map(|(k, v)| (format!("x-ms-meta-{k}"), v.as_str())).collect();
        let headers: Vec<_> = headers.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        self.call(200, "PUT", self.api.url(path, "comp=metadata"), &headers, None)
            .with_context(|| format!("cannot set metadata for {:?} at {self}", self.shown_url(path)))?;
        Ok(())
    }

    /// Requests the data of the blob at `path` from `offset`. A non-empty `etag` must match.
    fn open_blob(&self, path: &str, offset: u64, etag: &str) -> Result<Response> {
        let range = format!("bytes={offset}-");
        let mut headers = Vec::new();
        if offset > 0 {
            headers.push(("x-ms-range", range.as_str()));
        }
        if !etag.is_empty() {
            headers.push(("If-Match", etag));
        }
        self.api.call(&[200, 206], "GET", self.api.url(path, ""), &headers, None)
    }

    /// Copies the data of a blob to `w` and returns its size. An interrupted download is continued.
    fn download(&self, path: &str, mut response: Response, w: &mut dyn Write) -> Result<u64> {
        let etag = response.headers.value("ETag").to_owned();
        let (mut offset, mut retries) = (0, 0);
        loop {
            match copy_with(&mut response.body, w, |_| {}) {
                Ok(n) => return Ok(offset + n),
                Err(CopyError::Write(e)) => return Err(e.into()),
                Err(CopyError::Read(e, n)) => {
                    self.api.http.ctx.check()?;
                    offset += n;
                    retries = if n > 0 { 1 } else { retries + 1 };
                    if retries > MAX_DOWNLOAD_RETRIES {
                        return Err(e.into());
                    }
                    response = self.open_blob(path, offset, &etag)?;
                    if offset > 0 && response.status != 206 {
                        bail!("the storage doesn't support partial downloads; status code: {}", response.status);
                    }
                }
            }
        }
    }

    fn delete(&self, path: &str) -> Result<()> {
        if *DELETE_ALL_OBJECT_VERSIONS.get() {
            return self.delete_object_with_generations(path);
        }
        self.call(202, "DELETE", self.api.url(path, ""), &[], None)
            .with_context(|| format!("cannot delete {:?} at {self}", self.shown_url(path)))?;
        Ok(())
    }

    fn delete_object_with_generations(&self, path: &str) -> Result<()> {
        let mut versions = Vec::new();
        self.list(path, "&include=versions", |blob| {
            let version = blob.text_at(&["VersionId"]);
            // Either versioning is disabled or this is the current version.
            let is_current = version.is_empty() || blob.text_at(&["IsCurrentVersion"]) == "true";
            let query = if is_current { String::new() } else { format!("versionid={}", query_escape(version)) };
            versions.push((blob.text_at(&["Name"]).to_owned(), query));
            Ok(())
        })
        .with_context(|| format!("cannot list blobs at {path} (remote path {:?})", self.container))?;
        for (name, query) in versions {
            self.call(202, "DELETE", self.api.url(&name, &query), &[], None)
                .with_context(|| format!("cannot delete {path:?} at {}", self.container))?;
        }
        Ok(())
    }

    /// Waits until the copy to the blob at `path` ends. Returns its status with the description.
    fn wait_for_copy(&self, p: &Part, path: &str) -> Result<(String, String)> {
        loop {
            let response = self.call(200, "HEAD", self.api.url(path, ""), &[], None).with_context(|| {
                format!("failed to check copy status, cannot get properties of {:?} at {self}", p.path)
            })?;
            // After the copy will be finished status will be changed to success/failed/aborted
            // Ref: https://learn.microsoft.com/en-us/rest/api/storageservices/get-blob-properties#response-headers - x-ms-copy-status
            let status = response.headers.value("x-ms-copy-status");
            if status != "pending" {
                return Ok((status.to_owned(), response.headers.value("x-ms-copy-status-description").to_owned()));
            }
            self.api.http.ctx.sleep(self.copy_poll_interval)?;
        }
    }
}

/// Ensures that the directory is properly formatted for Azure Blob Storage.
///
/// It removes any leading slashes and ensures that the directory ends with a trailing slash.
fn clean_directory(dir: &str) -> String {
    let dir = dir.trim_start_matches('/');
    if dir.ends_with('/') { dir.to_owned() } else { format!("{dir}/") }
}

impl OriginFs for Fs {
    fn must_stop(&self) {
        self.api.http.ctx.cancel();
    }

    fn list_parts(&self) -> Result<Vec<Part>> {
        let mut parts = Vec::new();
        self.list(&self.dir, "", |blob| self.append_part(&mut parts, blob))
            .with_context(|| format!("cannot list blobs at {self} (remote path {:?})", self.container))?;
        Ok(parts)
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
        // Blob storage has no directories, so nothing to remove.
        Ok(())
    }

    fn copy_part(&self, src: &dyn OriginFs, p: &Part) -> Result<()> {
        let Some(src) = (src as &dyn Any).downcast_ref::<Fs>() else {
            bail!("cannot perform server-side copying from {src} to {self}: both of them must be AZBlob");
        };
        let path = self.path(p);
        // In order to support copy of files larger than 256MB, we need to use the async copy
        // Ref: https://learn.microsoft.com/en-us/rest/api/storageservices/copy-blob-from-url
        let src_url = src.api.url(&src.path(p), "").to_string();
        self.call(202, "PUT", self.api.url(&path, ""), &[("x-ms-copy-source", &src_url)], None)
            .with_context(|| format!("cannot start async copy {:?} from {src} to {self}", p.path))?;
        let (status, description) = self.wait_for_copy(p, &path)?;
        self.set_metadata(&path).with_context(|| format!("cannot set metadata for {:?} at {self}", p.path))?;
        if status != "success" {
            bail!(
                "copy of {:?} from {src} to {self} failed: expected status \"success\", received {status:?} (description: {description:?})",
                p.path
            );
        }
        Ok(())
    }

    fn download_part(&self, p: &Part, w: &mut dyn Write) -> Result<()> {
        let path = self.path(p);
        let url = || self.shown_url(&path);
        let response = self
            .open_blob(&path, 0, "")
            .with_context(|| format!("cannot open reader for {:?} at {self} (remote path {:?})", p.path, url()))?;
        let n = self
            .download(&path, response, w)
            .with_context(|| format!("cannot download {:?} from at {self} (remote path {:?})", p.path, url()))?;
        if n != p.size {
            bail!("wrong data size downloaded from {:?} at {self}; got {n} bytes; want {} bytes", p.path, p.size);
        }
        Ok(())
    }

    fn upload_part(&self, p: &Part, r: &mut dyn Read) -> Result<()> {
        let path = self.path(p);
        let n = self.upload(&path, r).with_context(|| {
            format!("cannot upload data to {:?} at {self} (remote path {:?})", p.path, self.shown_url(&path))
        })?;
        // Go doesn't check the size here, unlike for the other storages.
        if n != p.size {
            bail!("wrong data size uploaded to {:?} at {self}; got {n} bytes; want {} bytes", p.path, p.size);
        }
        self.set_metadata(&path).with_context(|| format!("cannot set metadata for {:?} at {self}", p.path))
    }

    /// Does nothing if the file doesn't exist.
    fn delete_file(&self, file_path: &str) -> Result<()> {
        if !self.has_file(file_path)? {
            return Ok(());
        }
        self.delete(&join(&self.dir, file_path))
    }

    /// The file is overwritten if it exists.
    fn create_file(&self, file_path: &str, data: &[u8]) -> Result<()> {
        let path = join(&self.dir, file_path);
        self.put_blob(&path, data.to_vec()).with_context(|| {
            let (len, url) = (data.len(), self.shown_url(&path));
            format!("cannot upload {len} bytes to {file_path:?} at {self} (remote path {url:?})")
        })?;
        self.set_metadata(&path).with_context(|| format!("cannot set metadata for {path:?} at {self}"))
    }

    fn has_file(&self, file_path: &str) -> Result<bool> {
        let path = join(&self.dir, file_path);
        let Err(e) = self.call(200, "HEAD", self.api.url(&path, ""), &[], None) else { return Ok(true) };
        if e.downcast_ref::<ResponseError>().is_some_and(|e| e.code == "BlobNotFound") {
            return Ok(false);
        }
        let url = self.shown_url(&path);
        errorf!("GetProperties({:?}) returned {:#}", url, e);
        Err(e.context(format!(
            "unexpected error when obtaining properties for {file_path:?} at {self} (remote path {url:?})"
        )))
    }

    fn read_file(&self, file_path: &str) -> Result<Vec<u8>> {
        let path = format!("{}{file_path}", self.dir);
        let mut response = self
            .open_blob(&path, 0, "")
            .with_context(|| format!("cannot download {file_path:?} at {self} (remote dir {:?})", self.dir))?;
        read_body(&mut response)
            .with_context(|| format!("cannot read {file_path:?} at {self} (remote dir {:?})", self.dir))
    }
}

#[cfg(test)]
mod tests;
