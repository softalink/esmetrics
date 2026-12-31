//! The list and watch of one URL.
use std::io::{self, BufReader, Read};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use esm_http::url::query_escape;
use esm_runtime::metrics::{Counter, get_or_create_counter};
use esm_runtime::{errorf, infof};
use esm_util::timeutil::BackoffTimer;
use serde::Deserialize;
use serde_json::Value;

use super::API_SERVER_TIMEOUT;
use super::endpoints::Endpoints;
use super::endpointslice::EndpointSlice;
use super::ingress::Ingress;
use super::namespace::Namespace;
use super::node::Node;
use super::pod::Pod;
use super::service::Service;
use super::types::{Kind, ListMeta, Object, ObjectsByKey, parse_list, parse_object};
use super::watcher::{GroupWatcher, Transport};
#[cfg(test)]
use crate::discovery::common::from_json;
use crate::discovery::common::{JsonError, from_value, is_plain_identifier};
use crate::redact::redact_url;

#[derive(Default, Deserialize)]
#[serde(default)]
struct WatchEvent {
    #[serde(rename = "type")]
    r#type: String,
    object: Value,
}

/// The object of a `BOOKMARK` event.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Bookmark {
    pub metadata: ListMeta,
}

/// The object of an `ERROR` event.
#[derive(Default, Deserialize)]
#[serde(default)]
struct ErrorStatus {
    code: i64,
}

#[cfg(test)]
pub(super) fn parse_bookmark(data: &[u8]) -> Result<Bookmark, JsonError> {
    from_json(data)
}

type ParseList = fn(Box<dyn Read + Send>) -> Result<(ObjectsByKey, ListMeta)>;
type ParseObject = fn(Value) -> Result<Object>;

fn parsers_of<T: Kind>() -> (ParseObject, ParseList) {
    (parse_object::<T>, |r| parse_list::<T>(BufReader::new(r)))
}

fn parsers(role: &str) -> (ParseObject, ParseList) {
    match role {
        "node" => parsers_of::<Node>(),
        "pod" => parsers_of::<Pod>(),
        "service" => parsers_of::<Service>(),
        "endpoints" => parsers_of::<Endpoints>(),
        "endpointslice" => parsers_of::<EndpointSlice>(),
        "ingress" => parsers_of::<Ingress>(),
        "namespace" => parsers_of::<Namespace>(),
        _ => esm_runtime::panicf!("BUG: unsupported role={:?}", role),
    }
}

/// What the logs say about the body of an error response: its length, up to 64 KiB.
pub(super) fn read_body(body: impl Read) -> String {
    let mut data = Vec::new();
    let _ = body.take(64 * 1024).read_to_end(&mut data);
    format!("{} bytes", data.len())
}

pub(super) struct UrlWatcher {
    gw: Arc<GroupWatcher>,
    role: String,
    /// The key of the watcher's state in the group.
    pub url: String,
    transport: Transport,
    parse_object: ParseObject,
    parse_list: ParseList,
    resource_version: String,
    objects_count: Arc<Counter>,
    objects_added: Arc<Counter>,
    objects_removed: Arc<Counter>,
    objects_updated: Arc<Counter>,
    stale_resource_versions: Arc<Counter>,
}

impl UrlWatcher {
    pub fn new(gw: Arc<GroupWatcher>, role: &str, url: String, transport: Transport) -> UrlWatcher {
        let counter =
            |name: &str| get_or_create_counter(&format!("vm_promscrape_discovery_kubernetes_{name}{{role={role:?}}}"));
        let (parse_object, parse_list) = parsers(role);
        UrlWatcher {
            gw,
            role: role.to_owned(),
            url,
            transport,
            parse_object,
            parse_list,
            resource_version: String::new(),
            objects_count: counter("objects"),
            objects_added: counter("objects_added_total"),
            objects_removed: counter("objects_removed_total"),
            objects_updated: counter("objects_updated_total"),
            stale_resource_versions: counter("stale_resource_versions_total"),
        }
    }

    fn url_with(&self, args: &str) -> String {
        let delimiter = if self.url.contains('?') { '&' } else { '?' };
        format!("{}{delimiter}{args}", self.url)
    }

    /// Lists the objects unless the resource version to watch from is known.
    pub fn reload_objects(&mut self) {
        if !self.resource_version.is_empty() {
            return;
        }
        let start = esm_runtime::clock::monotonic_nanos();
        let url = self.url_with("resourceVersion=0&resourceVersionMatch=NotOlderThan");
        let shown = redact_url(&url);
        let resp = match self.gw.do_request(&self.transport, &url) {
            Ok(resp) => resp,
            Err(e) => {
                if !self.gw.context.is_canceled() {
                    errorf!("cannot perform request to {:?}: {}", shown, format!("{e:#}").replace(&url, &shown));
                }
                return;
            }
        };
        if resp.status != 200 {
            let status = resp.status;
            errorf!(
                "unexpected status code for request to {:?}: {}; want 200; response: {}",
                shown,
                status,
                read_body(resp.body)
            );
            return;
        }
        let (objects, metadata) = match (self.parse_list)(resp.body) {
            Ok(v) => v,
            Err(e) => {
                if !self.gw.context.is_canceled() {
                    errorf!("cannot parse objects from {:?}: {:#}", shown, e);
                }
                return;
            }
        };
        let total = objects.len();
        let (added, updated, removed) = self.replace_objects(objects);
        self.objects_updated.add(updated as u64);
        self.objects_removed.add(removed as u64);
        self.objects_added.add(added as u64);
        self.objects_count.add_int64(added as i64 - removed as i64);
        self.resource_version = metadata.resource_version;
        infof!(
            "reloaded {} objects from {:?} in {:.3}s; updated={}, removed={}, added={}, resourceVersion={:?}",
            total,
            shown,
            (esm_runtime::clock::monotonic_nanos() - start) as f64 / 1e9,
            updated,
            removed,
            added,
            self.resource_version
        );
    }

    /// Returns the numbers of added, updated and removed objects.
    fn replace_objects(&self, mut new: ObjectsByKey) -> (usize, usize, usize) {
        let mut state = self.gw.state.lock();
        let Some(u) = state.m.get_mut(&self.url) else { return (0, 0, 0) };
        let mut updated = Vec::new();
        let mut removed = Vec::new();
        u.objects_by_key.retain(|key, prev| match new.remove(key) {
            Some(o) => {
                if *prev != o {
                    updated.push(key.clone());
                }
                *prev = o;
                true
            }
            None => {
                removed.push(key.clone());
                false
            }
        });
        let added: Vec<String> = new.keys().cloned().collect();
        u.objects_by_key.append(&mut new);
        u.need_recreate_scrape_works = false;
        state.remove_scrape_works(&self.url, &removed);
        state.update_scrape_works(&self.url, &updated);
        state.update_scrape_works(&self.url, &added);
        if !removed.is_empty() || !updated.is_empty() || !added.is_empty() {
            state.update_depended_scrape_works(&self.role);
        }
        (added.len(), updated.len(), removed.len())
    }

    fn update_object(&self, o: Object) {
        let mut state = self.gw.state.lock();
        let Some(u) = state.m.get_mut(&self.url) else { return };
        let key = o.key();
        match u.objects_by_key.insert(key.clone(), o) {
            None => {
                self.objects_count.inc();
                self.objects_added.inc();
            }
            Some(prev) => {
                if u.objects_by_key.get(&key) == Some(&prev) {
                    return;
                }
                self.objects_updated.inc();
            }
        }
        state.update_scrape_works(&self.url, std::slice::from_ref(&key));
        state.update_depended_scrape_works(&self.role);
    }

    fn remove_object(&self, key: String) {
        let mut state = self.gw.state.lock();
        let Some(u) = state.m.get_mut(&self.url) else { return };
        if u.objects_by_key.remove(&key).is_none() {
            return;
        }
        self.objects_count.dec();
        self.objects_removed.inc();
        state.remove_scrape_works(&self.url, &[key]);
        state.update_depended_scrape_works(&self.role);
    }

    pub fn watch_for_updates(mut self) {
        let gw = Arc::clone(&self.gw);
        let ctx = &gw.context;
        let mut backoff = BackoffTimer::new(Duration::from_secs(1), Duration::from_secs(30));
        let timeout = (API_SERVER_TIMEOUT.get().as_secs_f64() * 0.9) as u64;
        let watch_url = self.url_with(&format!("watch=1&allowWatchBookmarks=true&timeoutSeconds={timeout}"));
        while !ctx.is_canceled() {
            self.reload_objects();
            if self.resource_version.is_empty() {
                backoff.wait(ctx.done());
                continue;
            }
            let url = format!("{watch_url}&resourceVersion={}", query_escape(&self.resource_version));
            let shown = redact_url(&url);
            let resp = match self.gw.do_request(&self.transport, &url) {
                Ok(resp) => resp,
                Err(e) => {
                    if !ctx.is_canceled() {
                        errorf!("cannot perform request to {:?}: {}", shown, format!("{e:#}").replace(&url, &shown));
                        backoff.wait(ctx.done());
                    }
                    continue;
                }
            };
            if resp.status == 410 {
                backoff.reset();
                self.stale_resource_versions.inc();
                self.resource_version.clear();
                continue;
            }
            if resp.status != 200 {
                let status = resp.status;
                errorf!(
                    "unexpected status code for request to {:?}: {}; want 200; response: {}",
                    shown,
                    status,
                    read_body(resp.body)
                );
                backoff.wait(ctx.done());
                continue;
            }
            backoff.reset();
            if let Err(e) = self.read_object_update_stream(BufReader::new(resp.body)) {
                let eof = e.downcast_ref::<JsonError>().is_some_and(JsonError::is_eof)
                    || e.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::UnexpectedEof);
                if !eof && !ctx.is_canceled() {
                    errorf!("error when reading WatchEvent stream from {:?}: {:#}", shown, e);
                    self.resource_version.clear();
                }
                backoff.wait(ctx.done());
            }
        }
        get_or_create_counter(&format!("vm_promscrape_discovery_kubernetes_url_watchers{{role={:?}}}", self.role))
            .dec();
        infof!("stopped {} watcher for {:?}", self.role, redact_url(&self.url));
    }

    /// Applies the events of a watch until it ends; `Ok` if the objects must be listed anew.
    fn read_object_update_stream(&mut self, r: impl Read) -> Result<()> {
        let mut events = serde_json::Deserializer::from_reader(r).into_iter::<WatchEvent>();
        loop {
            let we = match events.next() {
                Some(we) => we.map_err(JsonError::from)?,
                None => return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into()),
            };
            let WatchEvent { r#type, mut object } = we;
            match r#type.as_str() {
                "ADDED" | "MODIFIED" => {
                    let o = (self.parse_object)(object).map_err(|e| anyhow!("cannot parse {type} object: {e:#}"))?;
                    self.update_object(o);
                }
                "DELETED" => {
                    let o = (self.parse_object)(object).map_err(|e| anyhow!("cannot parse {type} object: {e:#}"))?;
                    self.remove_object(o.key());
                }
                "BOOKMARK" => {
                    let bm: Bookmark = from_value(&mut object).map_err(|e| anyhow!("cannot parse bookmark: {e}"))?;
                    self.resource_version = bm.metadata.resource_version;
                }
                "ERROR" => {
                    let em: ErrorStatus =
                        from_value(&mut object).map_err(|e| anyhow!("cannot parse error message: {e}"))?;
                    if em.code == 410 {
                        self.stale_resource_versions.inc();
                        self.resource_version.clear();
                        return Ok(());
                    }
                    bail!("unexpected error message of {} bytes{}", object.to_string().len(), error_details(&object));
                }
                other => bail!(
                    "unexpected WatchEvent type of {} bytes: object of {} bytes{}",
                    other.len(),
                    object.to_string().len(),
                    error_details(&object)
                ),
            }
        }
    }
}

/// The numeric `code` and the `reason` of a Kubernetes `Status`, which say what went wrong
/// without quoting anything else of it.
pub(super) fn error_details(object: &Value) -> String {
    let mut out = String::new();
    if let Some(code) = object.get("code").and_then(Value::as_i64) {
        out.push_str(&format!(", code={code}"));
    }
    if let Some(reason) = object.get("reason").and_then(Value::as_str).filter(|r| is_plain_identifier(r)) {
        out.push_str(&format!(", reason={reason}"));
    }
    out
}
