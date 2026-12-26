//! The non-file fields of `multipart/form-data` bodies, as read by Go's `FormValue`.

/// Go's `maxMemory` of `FormValue` plus the 10 MiB it allows for the other fields. Unlike Go,
/// which spills files to disk, this bounds the whole body.
pub(super) const MAX_SIZE: u64 = (32 << 20) + (10 << 20);
/// Go's limit on the number of parts.
const MAX_PARTS: usize = 1000;

/// The fields of a `multipart/form-data` or `Content-Disposition` header value.
fn parameters(value: &str) -> (&str, Vec<(String, String)>) {
    let (kind, mut rest) = value.split_once(';').unwrap_or((value, ""));
    let mut params = Vec::new();
    while let Some((name, tail)) = rest.split_once('=') {
        let name = name.trim().to_ascii_lowercase();
        let tail = tail.trim_start();
        let mut value = String::new();
        rest = match tail.strip_prefix('"') {
            Some(quoted) => {
                let mut chars = quoted.chars();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => value.extend(chars.next()),
                        c => value.push(c),
                    }
                }
                chars.as_str().split_once(';').map_or("", |(_, r)| r)
            }
            None => {
                let (token, r) = tail.split_once(';').unwrap_or((tail, ""));
                value.push_str(token.trim());
                r
            }
        };
        params.push((name, value));
    }
    (kind.trim(), params)
}

fn parameter(params: Vec<(String, String)>, name: &str) -> Option<String> {
    params.into_iter().find(|(n, _)| n == name).map(|(_, v)| v)
}

/// The boundary of a `multipart/form-data` content type.
pub(super) fn boundary(content_type: &str) -> Option<String> {
    let (kind, params) = parameters(content_type);
    let boundary = parameter(params, "boundary")?;
    (kind.eq_ignore_ascii_case("multipart/form-data") && !boundary.is_empty()).then_some(boundary)
}

fn find(data: &[u8], needle: &[u8]) -> Option<usize> {
    data.windows(needle.len()).position(|w| w == needle)
}

/// The position of the next delimiter line, which starts with `delimiter`.
fn find_delimiter(data: &[u8], delimiter: &[u8]) -> Option<usize> {
    let mut from = 0;
    loop {
        let at = from + find(&data[from..], delimiter)?;
        let after = &data[at + delimiter.len()..];
        if after.starts_with(b"--") || matches!(after.first(), None | Some(b' ' | b'\t' | b'\r' | b'\n')) {
            return Some(at);
        }
        from = at + 1;
    }
}

type Field = (Vec<u8>, Vec<u8>);

/// The `(name, value)` pairs of `body`; `None` if it is malformed.
pub(super) fn parse(body: &[u8], boundary: &str) -> Option<Vec<Field>> {
    let dash = format!("--{boundary}").into_bytes();
    let delimiter = format!("\r\n--{boundary}").into_bytes();
    let start = if body.starts_with(&dash) { dash.len() } else { find_delimiter(body, &delimiter)? + delimiter.len() };
    let mut rest = &body[start..];
    let mut fields = Vec::new();
    for _ in 0..=MAX_PARTS {
        if rest.starts_with(b"--") {
            return Some(fields);
        }
        while let [b' ' | b'\t', tail @ ..] = rest {
            rest = tail;
        }
        rest = rest.strip_prefix(b"\r\n")?;
        let (head, tail) = match rest.strip_prefix(b"\r\n") {
            Some(tail) => (&b""[..], tail),
            None => {
                let end = find(rest, b"\r\n\r\n")?;
                (&rest[..end], &rest[end + 4..])
            }
        };
        let end = find_delimiter(tail, &delimiter)?;
        let head = String::from_utf8_lossy(head);
        let disposition = head.lines().filter_map(|l| l.split_once(':'));
        let disposition = disposition.into_iter().find(|(n, _)| n.eq_ignore_ascii_case("Content-Disposition"));
        if let Some((_, disposition)) = disposition {
            let (kind, params) = parameters(disposition.trim());
            let is_file = params.iter().any(|(n, v)| n == "filename" && !v.is_empty());
            let name = parameter(params, "name").unwrap_or_default();
            if kind.eq_ignore_ascii_case("form-data") && !name.is_empty() && !is_file {
                fields.push((name.into_bytes(), tail[..end].to_vec()));
            }
        }
        rest = &tail[end + delimiter.len()..];
    }
    None
}
