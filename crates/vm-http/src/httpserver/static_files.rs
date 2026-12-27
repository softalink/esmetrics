//! The `static` directory embedded in vminsert, vmagent and vmalert, served as Go's `http.FileServer` serves it.
use std::io::Write;

use super::{Request, ResponseWriter};

const BOOTSTRAP: &[u8] = include_bytes!("../../static/css/bootstrap.min.css");

enum Node {
    Dir(&'static [&'static str]),
    File(&'static [u8], &'static str),
}

fn lookup(path: &str) -> Option<Node> {
    match path {
        "/" => Some(Node::Dir(&["static/"])),
        "/static" => Some(Node::Dir(&["css/"])),
        "/static/css" => Some(Node::Dir(&["bootstrap.min.css"])),
        "/static/css/bootstrap.min.css" => Some(Node::File(BOOTSTRAP, "text/css; charset=utf-8")),
        _ => None,
    }
}

/// Go's `path.Clean` of an absolute path.
fn clean(path: &str) -> String {
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Redirects like `http.FileServer`: permanently and keeping the query.
fn local_redirect(w: &mut ResponseWriter, r: &Request, target: &str) {
    let location = match r.request_uri.split_once('?') {
        Some((_, query)) => format!("{target}?{query}"),
        None => target.to_owned(),
    };
    w.set_header("Location", &location);
    w.write_header(301);
}

fn not_found(w: &mut ResponseWriter) {
    w.error("404 page not found", 404);
}

/// Serves the file or directory at `path`, which starts with `/static`.
pub fn serve_static(w: &mut ResponseWriter, r: &Request, path: &str) {
    if path.ends_with("/index.html") {
        return local_redirect(w, r, "./");
    }
    let name = clean(path);
    let Some(node) = lookup(&name) else { return not_found(w) };
    let base = name.rsplit('/').next().unwrap_or_default();
    match node {
        Node::Dir(entries) => {
            if !path.ends_with('/') {
                return local_redirect(w, r, &format!("{base}/"));
            }
            w.set_header("Content-Type", "text/html; charset=utf-8");
            let mut body =
                "<!doctype html>\n<meta name=\"viewport\" content=\"width=device-width\">\n<pre>\n".to_owned();
            for e in entries {
                body.push_str(&format!("<a href=\"{e}\">{e}</a>\n"));
            }
            body.push_str("</pre>\n");
            let _ = w.write_all(body.as_bytes());
        }
        Node::File(data, content_type) => {
            if path.ends_with('/') {
                return local_redirect(w, r, &format!("../{base}"));
            }
            serve_file(w, r, data, content_type);
        }
    }
}

/// Writes `data`, or the part asked for by a `Range` header with a single range.
fn serve_file(w: &mut ResponseWriter, r: &Request, data: &[u8], content_type: &str) {
    w.set_header("Accept-Ranges", "bytes");
    w.set_header("Content-Type", content_type);
    let body = match parse_range(r.header("Range"), data.len()) {
        Range::Full => data,
        Range::Part(start, end) => {
            w.set_header("Content-Range", &format!("bytes {start}-{}/{}", end - 1, data.len()));
            w.set_header("Content-Length", &(end - start).to_string());
            w.write_header(206);
            &data[start..end]
        }
        Range::Unsatisfiable => {
            w.set_header("Content-Range", &format!("bytes */{}", data.len()));
            return w.error("invalid range: failed to overlap", 416);
        }
    };
    let _ = w.write_all(body);
}

#[derive(Debug, PartialEq)]
enum Range {
    Full,
    Part(usize, usize),
    Unsatisfiable,
}

fn parse_range(header: &str, len: usize) -> Range {
    let Some(spec) = header.strip_prefix("bytes=") else { return Range::Full };
    // Several ranges would need a multipart response; the whole file is a valid answer too.
    let Some((start, end)) = spec.split_once('-').filter(|_| !spec.contains(',')) else { return Range::Full };
    let (start, end) = (start.trim(), end.trim());
    if start.is_empty() {
        return match end.parse::<usize>() {
            Ok(n) if n > 0 => Range::Part(len.saturating_sub(n), len),
            _ => Range::Unsatisfiable,
        };
    }
    let Ok(start) = start.parse::<usize>() else { return Range::Full };
    let end = match end {
        "" => len,
        e => match e.parse::<usize>() {
            Ok(e) if e >= start => e.saturating_add(1).min(len),
            _ => return Range::Full,
        },
    };
    if start >= len { Range::Unsatisfiable } else { Range::Part(start, end) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("", 10), Range::Full);
        assert_eq!(parse_range("bytes=0-4", 10), Range::Part(0, 5));
        assert_eq!(parse_range("bytes=5-", 10), Range::Part(5, 10));
        assert_eq!(parse_range("bytes=-3", 10), Range::Part(7, 10));
        assert_eq!(parse_range("bytes=4-100", 10), Range::Part(4, 10));
        assert_eq!(parse_range("bytes=10-", 10), Range::Unsatisfiable);
        assert_eq!(parse_range("bytes=1-2,3-4", 10), Range::Full);
    }
}
