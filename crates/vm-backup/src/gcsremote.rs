//! `lib/backup/gcsremote`: backups in Google Cloud Storage.
//!
//! The requests are those which the Cloud Storage library for Go sends for the same calls.
use std::any::Any;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use vm_http::client::{Request, Response};
use vm_http::tls::TlsConfig;
use vm_http::url::{path_escape, query_escape};
use vm_runtime::infof;

use crate::Context;
use crate::checksum::Crc32c;
use crate::common::{DELETE_ALL_OBJECT_VERSIONS, OriginFs, Part, RemoteFs};
use crate::filepath::join;
use crate::fscommon::ignore_path;
use crate::net::{CopyError, HttpClient, copy_with, read_body, read_chunk};

mod api;
mod auth;

use api::{Api, is_not_found};
use auth::Env;

/// Bigger objects are uploaded in chunks of this size.
const CHUNK_SIZE: usize = 16 * 1024 * 1024;
/// The time limit for the retries of a chunk.
const CHUNK_RETRY_DEADLINE: Duration = Duration::from_secs(32);
/// The attempts to send a chunk of which the storage takes nothing.
const MAX_STALLS: u32 = 5;
/// The attempts to continue an interrupted download without getting any more data.
const MAX_DOWNLOAD_RETRIES: u32 = 5;

/// Filesystem for backups in GCS.
pub struct Fs {
    bucket: String,
    /// The directory without leading slashes and with a trailing one.
    dir: String,
    /// Metadata to be set for uploaded objects.
    metadata: BTreeMap<String, String>,
    api: Api,
}

impl std::fmt::Display for Fs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GCS{{bucket: {:?}, dir: {:?}}}", self.bucket, self.dir)
    }
}

/// Escapes the name of a bucket or of an object as one path segment.
fn escape(s: &str) -> String {
    query_escape(s).replace('+', "%20")
}

/// The numbers of the API are strings.
fn parse_u64(v: &Value) -> Option<u64> {
    v.as_str().map_or_else(|| v.as_u64(), |s| s.parse().ok())
}

impl Fs {
    /// Default credentials are used if `creds_file_path` is empty.
    ///
    /// The returned fs must be stopped when no long needed with `must_stop` call.
    pub fn new(
        ctx: &Context,
        creds_file_path: &str,
        bucket: &str,
        dir: &str,
        metadata: BTreeMap<String, String>,
    ) -> Result<Fs> {
        let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        Self::with_env(ctx, creds_file_path, bucket, dir, metadata, &env)
    }

    fn with_env(
        ctx: &Context,
        creds_file_path: &str,
        bucket: &str,
        dir: &str,
        metadata: BTreeMap<String, String>,
        env: Env<'_>,
    ) -> Result<Fs> {
        let http = HttpClient::new(&ctx.child(), "vmbackup_gcs_client", TlsConfig::default());
        let api = Api::new(http, creds_file_path, env).map_err(|e| {
            let e = e.context("dialing");
            match creds_file_path {
                "" => e.context("cannot create default gcs client"),
                path => e.context(format!("cannot create gcs client with credsFile {path:?}")),
            }
        })?;
        let dir = format!("{}/", dir.trim_start_matches('/').trim_end_matches('/'));
        Ok(Fs { bucket: bucket.to_owned(), dir, metadata, api })
    }

    fn path(&self, p: &Part) -> String {
        p.remote_path(&self.dir)
    }

    /// The path of `object` in the JSON API.
    fn object_url(&self, object: &str) -> String {
        format!("/storage/v1/b/{}/o/{}", escape(&self.bucket), escape(object))
    }

    /// Calls `f` for the objects whose names start with `prefix`.
    fn list(&self, prefix: &str, args: &str, mut f: impl FnMut(&Value) -> Result<()>) -> Result<()> {
        let mut token = String::new();
        loop {
            let path = format!(
                "/storage/v1/b/{}/o?alt=json{args}&pageToken={}&prefix={}&prettyPrint=false&projection=full",
                escape(&self.bucket),
                query_escape(&token),
                query_escape(prefix)
            );
            let page = self
                .api
                .call_json(&self.api.request("GET", &path)?)
                .map_err(|e| if is_not_found(&e) { e.context("storage: bucket doesn't exist") } else { e })?;
            for item in page["items"].as_array().into_iter().flatten() {
                f(item)?;
            }
            match page["nextPageToken"].as_str().unwrap_or("") {
                "" => return Ok(()),
                next if next == token => bail!("the storage returned the same page again"),
                next => next.clone_into(&mut token),
            }
        }
    }

    fn append_part(&self, parts: &mut Vec<Part>, item: &Value) -> Result<()> {
        let (file, dir) = (item["name"].as_str().unwrap_or(""), &self.dir);
        let Some(remote_path) = file.strip_prefix(dir) else {
            bail!("unexpected prefix for gcs key {file:?}; want {dir:?}");
        };
        if ignore_path(file) {
            return Ok(());
        }
        let Some(mut p) = Part::parse_from_remote_path(remote_path) else {
            infof!("skipping unknown object {:?}", file);
            return Ok(());
        };
        p.actual_size =
            parse_u64(&item["size"]).with_context(|| format!("cannot parse the size of gcs key {file:?}"))?;
        let md5 = STANDARD.decode(item["md5Hash"].as_str().unwrap_or("")).unwrap_or_default();
        if md5.len() == 16 {
            p.md5 = md5;
        }
        parts.push(p);
        Ok(())
    }

    fn metadata_object(&self) -> Value {
        if self.metadata.is_empty() { json!({}) } else { json!({ "metadata": self.metadata }) }
    }

    fn upload_url(&self, object: &str, upload_type: &str) -> String {
        format!(
            "/upload/storage/v1/b/{}/o?alt=json&name={}&prettyPrint=false&projection=full&uploadType={upload_type}",
            escape(&self.bucket),
            query_escape(object)
        )
    }

    /// Uploads the data from `r` and returns its size.
    fn upload(&self, object: &str, r: &mut dyn Read) -> Result<u64> {
        let first = read_chunk(r, CHUNK_SIZE)?;
        let mut attrs = self.metadata_object();
        attrs["bucket"] = self.bucket.as_str().into();
        attrs["name"] = object.into();
        if first.len() == CHUNK_SIZE {
            return self.upload_resumable(object, &attrs, first, r);
        }
        let mut crc = Crc32c::default();
        crc.update(&first);
        attrs["crc32c"] = crc.base64().into();
        let boundary: String = (0..2).map(|_| format!("{:032x}", rand::random::<u128>())).collect();
        let mut body = format!(
            "--{boundary}\r\nContent-Type: application/json\r\n\r\n{attrs}\n\r\n--{boundary}\r\nContent-Type: {CONTENT_TYPE}\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(&first);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let mut request = self.api.request("POST", &self.upload_url(object, "multipart"))?.with_body(body);
        request.headers.set("Content-Type", &format!("multipart/related; boundary={boundary}"));
        self.api.call(&request)?;
        Ok(first.len() as u64)
    }

    fn upload_resumable(&self, object: &str, attrs: &Value, first: Vec<u8>, r: &mut dyn Read) -> Result<u64> {
        let body = format!("{attrs}\n").into_bytes();
        let mut request = self.api.request("POST", &self.upload_url(object, "resumable"))?.with_body(body);
        request.headers.set("Content-Type", "application/json");
        request.headers.set("X-Upload-Content-Type", CONTENT_TYPE);
        let response = self.api.call(&request)?;
        // The URL has the id of the upload, which allows to write the object, so it isn't shown in the errors.
        let location = response.headers.value("Location").to_owned();
        let session = Request::new("POST", &location).map_err(|_| anyhow!("invalid location of a resumable upload"))?;

        let mut crc = Crc32c::default();
        let (mut offset, mut chunk) = (0, first);
        loop {
            crc.update(&chunk);
            let is_last = chunk.len() < CHUNK_SIZE;
            let end = offset + chunk.len() as u64;
            let is_done = self.upload_chunk(&session, offset, chunk, is_last.then_some(&crc))?;
            match (is_done, is_last) {
                (true, true) => return Ok(end),
                (true, false) => bail!("the storage finished the upload after {end} bytes, but there is more data"),
                (false, true) => bail!("the storage didn't finish the upload after all the {end} bytes"),
                (false, false) => {}
            }
            offset = end;
            chunk = read_chunk(r, CHUNK_SIZE)?;
        }
    }

    /// Uploads a chunk at `offset`, the last one with the checksum of the object. Returns true if the upload is done.
    fn upload_chunk(&self, session: &Request, mut offset: u64, chunk: Vec<u8>, crc: Option<&Crc32c>) -> Result<bool> {
        let end = offset + chunk.len() as u64;
        let mut chunk = chunk;
        let mut stalls = 0;
        loop {
            let total = if crc.is_some() { end.to_string() } else { "*".to_owned() };
            let range = if chunk.is_empty() {
                format!("bytes */{total}")
            } else {
                format!("bytes {offset}-{}/{total}", end - 1)
            };
            let mut request = session.clone().with_body(chunk);
            request.headers.set("Content-Range", &range);
            request.headers.set("Content-Type", CONTENT_TYPE);
            // Otherwise the status may be taken for a redirect.
            request.headers.set("X-GUploader-No-308", "yes");
            if let Some(crc) = crc {
                request.headers.set("X-Goog-Hash", &format!("crc32c={}", crc.base64()));
            }
            let response = self.api.call_chunk(&request, CHUNK_RETRY_DEADLINE).map_err(|e| {
                // The transport names the URL.
                let text = format!("{e:#}").replace(&session.url.redacted(), "the upload url");
                anyhow!(text.replace(&session.url.to_string(), "the upload url"))
            })?;
            let is_incomplete =
                response.status == 308 || response.headers.value("X-Http-Status-Code-Override") == "308";
            if !is_incomplete {
                return Ok(true);
            }
            // The storage may have taken only a part of the chunk.
            let stored = response.headers.value("Range").rsplit_once('-').and_then(|(_, last)| last.parse().ok());
            let stored = stored.map_or(0, |last: u64| last.saturating_add(1));
            if stored == end {
                return Ok(false);
            }
            stalls = if stored > offset { 0 } else { stalls + 1 };
            if stored < offset || stored > end || stalls > MAX_STALLS {
                bail!("the storage has {stored} bytes of the upload after sending the bytes from {offset} to {end}");
            }
            chunk = request.body.map_or(Vec::new(), |body| body[(stored - offset) as usize..].to_vec());
            offset = stored;
        }
    }

    /// Requests the data of `object`. `args` is a query string.
    fn open_object(&self, object: &str, args: &str, offset: u64) -> Result<Response> {
        let path = format!("/{}/{}{args}", path_escape(&self.bucket), escape(object));
        let mut request = self.api.request("GET", &path)?;
        if offset > 0 {
            request.headers.set("Range", &format!("bytes={offset}-"));
        }
        self.api.call(&request).map_err(object_error)
    }

    /// Copies the data of `object` to `w` and returns its size. An interrupted download is continued.
    fn download(&self, object: &str, mut response: Response, w: &mut dyn Write) -> Result<u64> {
        let generation = match response.headers.value("X-Goog-Generation") {
            "" => String::new(),
            g => format!("?generation={}", query_escape(g)),
        };
        let hashes = response.headers.values("X-Goog-Hash").flat_map(|v| v.split(','));
        let want_crc = hashes.filter_map(|h| h.trim().strip_prefix("crc32c=")).next().map(str::to_owned);
        let size = response.content_length;
        let mut crc = Crc32c::default();
        let (mut offset, mut retries) = (0, 0);
        loop {
            match copy_with(&mut response.body, w, |data| crc.update(data)) {
                Ok(n) => {
                    offset += n;
                    break;
                }
                Err(CopyError::Write(e)) => return Err(e.into()),
                Err(CopyError::Read(e, n)) => {
                    self.api.http.ctx.check()?;
                    offset += n;
                    retries = if n > 0 { 1 } else { retries + 1 };
                    if Some(offset) == size {
                        break;
                    }
                    if retries > MAX_DOWNLOAD_RETRIES {
                        return Err(e.into());
                    }
                    response = self.open_object(object, &generation, offset)?;
                    if offset > 0 && response.status != 206 {
                        bail!("the storage doesn't support partial downloads; status code: {}", response.status);
                    }
                }
            }
        }
        if let Some(want) = want_crc
            && want != crc.base64()
        {
            bail!("storage: bad CRC on read: got {}, want {want}", crc.base64());
        }
        Ok(offset)
    }

    fn delete(&self, path: &str) -> Result<()> {
        if *DELETE_ALL_OBJECT_VERSIONS.get() {
            self.delete_object_with_generations(path)
        } else {
            self.delete_object(path, "")
        }
    }

    /// Deletes all the generations of the object at `path`.
    fn delete_object_with_generations(&self, path: &str) -> Result<()> {
        let mut generations = Vec::new();
        self.list(path, "&versions=true", |item| {
            generations.push(item["generation"].as_str().unwrap_or("").to_owned());
            Ok(())
        })
        .with_context(|| format!("cannot read {path:?} at {self}"))?;
        generations.iter().try_for_each(|g| self.delete_object(path, g))
    }

    /// Deletes the object at `path`, if it exists: its latest generation if `generation` is empty.
    fn delete_object(&self, path: &str, generation: &str) -> Result<()> {
        let generation = match generation {
            "" => String::new(),
            g => format!("&generation={}", query_escape(g)),
        };
        let url = format!("{}?alt=json{generation}&prettyPrint=false", self.object_url(path));
        match self.api.call(&self.api.request("DELETE", &url)?) {
            Err(e) if !is_not_found(&e) => Err(e.context(format!("cannot delete {path:?} at {self}"))),
            _ => Ok(()),
        }
    }
}

const CONTENT_TYPE: &str = "application/octet-stream";

fn object_error(e: anyhow::Error) -> anyhow::Error {
    if is_not_found(&e) { e.context("storage: object doesn't exist") } else { e }
}

impl OriginFs for Fs {
    fn must_stop(&self) {
        self.api.http.ctx.cancel();
    }

    fn list_parts(&self) -> Result<Vec<Part>> {
        let mut parts = Vec::new();
        let args = "&fields=nextPageToken%2Cprefixes%2Citems%28name%2Csize%2Cmd5Hash%29";
        self.list(&self.dir, args, |item| self.append_part(&mut parts, item))
            .with_context(|| format!("error when iterating objects at {:?}", self.dir))?;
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
        // GCS has no directories, so nothing to remove.
        Ok(())
    }

    fn copy_part(&self, src: &dyn OriginFs, p: &Part) -> Result<()> {
        let Some(src) = (src as &dyn Any).downcast_ref::<Fs>() else {
            bail!("cannot perform server-side copying from {src} to {self}: both of them must be GCS");
        };
        let what = || format!("cannot copy {:?} from {src} to {self}", p.path);
        let dst_path = self.path(p);
        let url = format!(
            "{}/rewriteTo/b/{}/o/{}?alt=json&prettyPrint=false&projection=full",
            src.object_url(&src.path(p)),
            escape(&self.bucket),
            escape(&dst_path)
        );
        let body: std::sync::Arc<[u8]> = format!("{}\n", self.metadata_object()).into_bytes().into();
        let mut token = String::new();
        loop {
            // Big objects are copied by several calls.
            let mut request = self.api.request("POST", &format!("{url}{token}"))?.with_body(body.clone());
            request.headers.set("Content-Type", "application/json");
            let answer = self.api.call_json(&request).map_err(object_error).with_context(what)?;
            if answer["done"].as_bool() != Some(true) {
                let next = answer["rewriteToken"].as_str().filter(|t| !t.is_empty());
                let next = next.context("missing rewriteToken in the response").with_context(what)?;
                token = format!("&rewriteToken={}", query_escape(next));
                continue;
            }
            let size = parse_u64(&answer["resource"]["size"]).unwrap_or(0);
            if size != p.size {
                bail!(
                    "unexpected {:?} size after copying from {src} to {self}; got {size} bytes; want {} bytes",
                    p.path,
                    p.size
                );
            }
            return Ok(());
        }
    }

    fn download_part(&self, p: &Part, w: &mut dyn Write) -> Result<()> {
        let path = self.path(p);
        let response = self
            .open_object(&path, "", 0)
            .with_context(|| format!("cannot open reader for {:?} at {self} (remote path {path:?})", p.path))?;
        let n = self
            .download(&path, response, w)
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
        self.delete(&join(&self.dir, file_path))
    }

    /// The file is overwritten if it exists.
    fn create_file(&self, file_path: &str, data: &[u8]) -> Result<()> {
        let path = join(&self.dir, file_path);
        let len = data.len();
        self.upload(&path, &mut &data[..])
            .with_context(|| format!("cannot upload {len} bytes to {file_path:?} at {self} (remote path {path:?})"))?;
        Ok(())
    }

    fn has_file(&self, file_path: &str) -> Result<bool> {
        let path = join(&self.dir, file_path);
        let url = format!("{}?alt=json&prettyPrint=false&projection=full", self.object_url(&path));
        match self.api.call(&self.api.request("GET", &url)?) {
            Ok(mut response) => {
                // Reading it lets the connection be reused.
                let _ = read_body(&mut response);
                Ok(true)
            }
            Err(e) if is_not_found(&e) => Ok(false),
            Err(e) => Err(e.context(format!(
                "unexpected error when obtaining attributes for {file_path:?} at {self} (remote path {path:?})"
            ))),
        }
    }

    fn read_file(&self, file_path: &str) -> Result<Vec<u8>> {
        let path = join(&self.dir, file_path);
        let mut data = Vec::new();
        self.open_object(&path, "", 0)
            .and_then(|response| self.download(&path, response, &mut data))
            .with_context(|| format!("cannot read {file_path:?} at {self} (remote path {path:?})"))?;
        Ok(data)
    }
}

#[cfg(test)]
mod tests;
