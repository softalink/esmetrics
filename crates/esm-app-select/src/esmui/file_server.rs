//! The part of Go's `http.FileServer` which the embedded files need: redirects to canonical
//! paths, directory listings and range requests.
use std::io::Write as _;

use esm_http::httpserver::{Request, ResponseWriter};
use esm_http::url::Url;

/// The embedded files: paths and contents, sorted by path.
pub(crate) type Files = [(&'static str, &'static [u8])];

/// The content of the file.
pub(super) fn read(files: &Files, name: &str) -> Option<&'static [u8]> {
    files.binary_search_by(|(path, _)| path.cmp(&name)).ok().map(|i| files[i].1)
}

/// `esm-http` compresses responses of at least this size.
const MIN_COMPRESSED_SIZE: usize = 1024;

/// `path.Clean` of a rooted path, without the leading slash.
fn clean(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/")
}

/// The last element of the path (`path.Base`).
fn base(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

fn is_dir(files: &Files, name: &str) -> bool {
    files.iter().any(|(path, _)| path.strip_prefix(name).is_some_and(|rest| rest.starts_with('/')))
}

fn redirect(w: &mut ResponseWriter, r: &Request, to: &str) {
    let mut location = to.to_owned();
    if !r.url.raw_query.is_empty() {
        location.push('?');
        location.push_str(&r.url.raw_query);
    }
    w.set_header("Location", &location);
    w.write_header(301);
}

fn content_type(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("") {
        "css" => "text/css; charset=utf-8",
        "html" => "text/html; charset=utf-8",
        "jpg" => "image/jpeg",
        "js" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "md" => "text/markdown; charset=utf-8",
        "svg" => "image/svg+xml",
        _ => "text/plain; charset=utf-8",
    }
}

/// The start and the length of a single range.
enum Range {
    Full,
    Part(usize, usize),
    /// The error and whether the size is reported.
    Unsatisfiable(&'static str, bool),
}

/// Parses `Range`. Several ranges are answered with the whole content, which RFC 9110 allows.
fn parse_range(header: &str, size: usize) -> Range {
    let invalid = Range::Unsatisfiable("invalid range", false);
    if header.is_empty() {
        return Range::Full;
    }
    let Some(spec) = header.strip_prefix("bytes=") else { return invalid };
    let mut ranges = spec.split(',').map(str::trim).filter(|s| !s.is_empty());
    let (Some(range), None) = (ranges.next(), ranges.next()) else { return Range::Full };
    let Some((start, end)) = range.split_once('-') else { return invalid };
    let (start, end) = (start.trim(), end.trim());
    if start.is_empty() {
        // The last `end` bytes. As in Go, zero of them is a valid empty range.
        let Ok(n) = end.parse::<usize>() else { return invalid };
        let n = n.min(size);
        return Range::Part(size - n, n);
    }
    let Ok(start) = start.parse::<usize>() else { return invalid };
    if start >= size {
        return Range::Unsatisfiable("invalid range: failed to overlap", true);
    }
    let end = match end {
        "" => size - 1,
        end => match end.parse::<usize>() {
            Ok(end) if end >= start => end.min(size - 1),
            _ => return invalid,
        },
    };
    Range::Part(start, end - start + 1)
}

/// Whether `esm-http` is going to compress the response.
fn is_compressed(r: &Request, content_type: &str, len: usize) -> bool {
    len >= MIN_COMPRESSED_SIZE && !content_type.starts_with("image/j") && r.header("Accept-Encoding").contains("gzip")
}

fn serve_content(w: &mut ResponseWriter, r: &Request, name: &str, data: &[u8]) {
    let content_type = content_type(name);
    w.set_header("Content-Type", content_type);
    let data = match parse_range(r.header("Range"), data.len()) {
        Range::Full => data,
        Range::Part(start, len) => {
            // The end of an empty range precedes its start, as Go writes it.
            let end = (start + len) as i64 - 1;
            w.set_header("Content-Range", &format!("bytes {start}-{end}/{}", data.len()));
            w.write_header(206);
            &data[start..start + len]
        }
        Range::Unsatisfiable(message, with_size) => {
            if with_size {
                w.set_header("Content-Range", &format!("bytes */{}", data.len()));
            }
            w.error(message, 416);
            return;
        }
    };
    // Ranges of a compressed response would be meaningless.
    if !is_compressed(r, content_type, data.len()) {
        w.set_header("Accept-Ranges", "bytes");
    }
    let _ = w.write_all(data);
}

fn list_dir(files: &Files, w: &mut ResponseWriter, name: &str) {
    let mut entries: Vec<String> = files
        .iter()
        .filter_map(|(path, _)| path.strip_prefix(name)?.strip_prefix('/'))
        .map(|rest| match rest.split_once('/') {
            Some((dir, _)) => format!("{dir}/"),
            None => rest.to_owned(),
        })
        .collect();
    entries.sort();
    entries.dedup();
    let mut body = "<!doctype html>\n<meta name=\"viewport\" content=\"width=device-width\">\n<pre>\n".to_owned();
    for entry in entries {
        // The names of the embedded files need no escaping.
        let href = Url { path: entry.clone(), ..Url::default() }.escaped_path();
        body.push_str(&format!("<a href=\"{href}\">{entry}</a>\n"));
    }
    body.push_str("</pre>\n");
    w.set_header("Content-Type", "text/html; charset=utf-8");
    let _ = w.write_all(body.as_bytes());
}

/// Serves `path` from the embedded files.
pub(crate) fn serve(files: &Files, w: &mut ResponseWriter, r: &Request, path: &str) {
    if path.ends_with("/index.html") {
        redirect(w, r, "./");
        return;
    }
    let name = clean(path);
    if is_dir(files, &name) {
        if !path.ends_with('/') {
            redirect(w, r, &format!("{}/", base(path)));
            return;
        }
        let index = format!("{name}/index.html");
        match read(files, &index) {
            Some(data) => serve_content(w, r, &index, data),
            None => list_dir(files, w, &name),
        }
        return;
    }
    let Some(data) = read(files, &name) else {
        w.error("404 page not found", 404);
        return;
    };
    if path.ends_with('/') {
        redirect(w, r, &format!("../{}", base(path)));
        return;
    }
    serve_content(w, r, &name, data);
}
