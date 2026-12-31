//! Choosing and building the backend URL: `target_url.go`.
use esm_http::headers::Headers;
use esm_http::url::{Url, Values};

use super::config::{Header, HeadersConf, QueryArg, Regex, UserInfo};
use super::url_prefix::UrlPrefix;

/// Appends the path and the query args of `request_url` to the backend URL.
pub(super) fn merge_urls(backend: &Url, request_url: &Url, drop_parts: i64, merge_query_args: &[String]) -> Url {
    let mut target = backend.clone();
    let src_path = drop_prefix_parts(&request_url.path, drop_parts);
    if src_path.starts_with('/')
        && let Some(path) = target.path.strip_suffix('/')
    {
        target.path = path.to_owned();
    }
    target.path.push_str(src_path);

    let request_args = request_url.query();
    if request_args.is_empty() {
        return target;
    }
    let backend_args = target.query();
    let has = |args: &Values, name: &[u8]| args.iter_bytes().any(|(k, _)| k == name);
    let mut args = backend_args.clone();
    for (k, v) in request_args.iter_bytes() {
        // Skip clashed client query args for security reasons.
        if !has(&backend_args, k) || merge_query_args.iter().any(|name| name.as_bytes() == k) {
            args.add_bytes(k.to_vec(), v.to_vec());
        }
    }
    target.raw_query = args.encode();
    target
}

/// Drops the first `parts` parts of `path`.
pub(super) fn drop_prefix_parts(path: &str, parts: i64) -> &str {
    let mut path = path;
    for _ in 0..parts {
        path = path.strip_prefix('/').unwrap_or(path);
        let Some(n) = path.find('/') else { return "" };
        path = &path[n..];
    }
    path
}

/// The backends for a request.
pub(super) enum Route<'a> {
    Found(&'a UrlPrefix, &'a HeadersConf),
    /// Excluded by `deny_paths`.
    Denied,
    Missing,
}

impl UserInfo {
    pub fn route(&self, u: &Url, host: &str, h: &Headers) -> Route<'_> {
        let is_any = |regexs: &[Regex], s: &str| regexs.iter().any(|r| r.is_match(s));
        let args = u.query();
        for m in &self.url_maps {
            let is_match = (m.src_hosts.is_empty() || is_any(&m.src_hosts, host))
                && (m.src_paths.is_empty() || is_any(&m.src_paths, &u.path))
                && matches_filters(&m.src_query_args, m.src_query_args_match_all, |a| match_query_arg(a, &args))
                && matches_filters(&m.src_headers, m.src_headers_match_all, |f| match_header(f, h));
            if !is_match {
                continue;
            }
            if is_any(&m.deny_paths, &u.path) {
                return Route::Denied;
            }
            return match &m.url_prefix {
                Some(up) => Route::Found(up, &m.headers_conf),
                None => Route::Missing,
            };
        }
        match &self.url_prefix {
            Some(up) => Route::Found(up, &self.headers_conf),
            None => Route::Missing,
        }
    }
}

/// Whether all the filters match, or any of them if `match_all` isn't set. No filters match everything.
fn matches_filters<T>(filters: &[T], match_all: bool, is_match: impl Fn(&T) -> bool) -> bool {
    filters.is_empty() || if match_all { filters.iter().all(is_match) } else { filters.iter().any(is_match) }
}

fn match_query_arg(filter: &QueryArg, args: &Values) -> bool {
    args.get_all_bytes(&filter.name).any(|v| filter.value.is_match(v))
}

fn match_header(filter: &Header, h: &Headers) -> bool {
    h.values(&filter.name).any(|v| v == filter.value)
}

/// Go's `path.Clean`.
pub(super) fn clean_path(path: &str) -> String {
    let is_rooted = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            ".." if is_rooted => {}
            part => parts.push(part),
        }
    }
    let joined = parts.join("/");
    match (is_rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_owned(),
        (false, false) => joined,
    }
}

/// Cleans the path of a request, which prevents attacks with `..` in it.
pub(super) fn normalize_url(url: &Url) -> Url {
    let mut path = clean_path(&url.path);
    if path == "." {
        "/".clone_into(&mut path);
    }
    if !path.ends_with('/') && url.path.ends_with('/') {
        // Cleaning removes the trailing slash.
        // This should fix https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1752
        path.push('/');
    }
    if !path.starts_with('/') {
        path.insert(0, '/');
    }
    if path == "/" {
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/pull/1554
        path.clear();
    }
    Url { path, ..url.clone() }
}
