//! The response writer: buffering, chunked encoding and gzip compression.
use esm_runtime::logger;
use std::io::{self, Write};

use flate2::{Compress, Compression, FlushCompress};
use parking_lot::Mutex;

use crate::headers::Headers;
use crate::wire::{Framing, SharedWire};

/// A response up to this size is sent with `Content-Length` in one write.
const BUFFER_SIZE: usize = 4 * 1024;
/// Smaller responses aren't compressed.
const GZIP_MIN_SIZE: u64 = 1024;
/// Compressed or plain bytes are sent once a chunk is this large.
const CHUNK_SIZE: usize = 16 * 1024;
/// The compressors kept for reuse.
const MAX_POOLED_COMPRESSORS: usize = 16;
/// How much of an unread request body is skipped to keep the connection, as in Go.
pub(super) const MAX_DRAIN_BYTES: u64 = 256 << 10;

static COMPRESSORS: Mutex<Vec<Compress>> = Mutex::new(Vec::new());

/// A compressor which goes back to the pool when dropped.
struct Gzip(Option<Compress>);

impl Gzip {
    fn new() -> Self {
        Gzip(Some(COMPRESSORS.lock().pop().unwrap_or_else(|| Compress::new_gzip(Compression::fast(), 15))))
    }

    fn write(&mut self, data: &[u8], out: &mut Vec<u8>, flush: FlushCompress) -> io::Result<()> {
        self.0.as_mut().map_or(Ok(()), |c| deflate(c, data, out, flush))
    }
}

impl Drop for Gzip {
    fn drop(&mut self) {
        let Some(mut c) = self.0.take() else { return };
        c.reset();
        let mut pool = COMPRESSORS.lock();
        if pool.len() < MAX_POOLED_COMPRESSORS.min(2 * esm_runtime::cgroup::available_cpus()) {
            pool.push(c);
        }
    }
}

/// Appends the compressed form of `data` to `out`.
fn deflate(c: &mut Compress, mut data: &[u8], out: &mut Vec<u8>, flush: FlushCompress) -> io::Result<()> {
    loop {
        if out.capacity() - out.len() < 1024 {
            out.reserve(CHUNK_SIZE);
        }
        let before = c.total_in();
        let status = c.compress_vec(data, out, flush).map_err(io::Error::other)?;
        data = &data[(c.total_in() - before) as usize..];
        let done = match flush {
            FlushCompress::Finish => status == flate2::Status::StreamEnd,
            // A flush is complete once the output wasn't filled up.
            _ => data.is_empty() && out.len() < out.capacity(),
        };
        if done {
            return Ok(());
        }
    }
}

enum Sink {
    Conn(SharedWire),
    /// Collects the response in memory, like `httptest.ResponseRecorder`.
    Recorder,
}

/// The response to one request.
pub struct ResponseWriter {
    sink: Sink,
    headers: Headers,
    status: u16,
    /// Whether the status is fixed, by `write_header`, a write or a flush.
    started: bool,
    /// Body bytes not sent yet.
    pending: Vec<u8>,
    /// The status line and the headers have been sent.
    committed: bool,
    chunked: bool,
    /// How much of the body is missing, if the handler has announced the length.
    missing: Option<u64>,
    gzip: Option<Gzip>,
    accept_gzip: bool,
    head_only: bool,
    http11: bool,
    pub(super) keep_alive: bool,
    aborted: bool,
    failed: Option<io::ErrorKind>,
}

impl Default for ResponseWriter {
    fn default() -> Self {
        Self::recorder()
    }
}

impl ResponseWriter {
    fn with_sink(sink: Sink) -> Self {
        Self {
            sink,
            headers: Headers::new(),
            status: 200,
            started: false,
            pending: Vec::new(),
            committed: false,
            chunked: false,
            missing: None,
            gzip: None,
            accept_gzip: false,
            head_only: false,
            http11: true,
            keep_alive: true,
            aborted: false,
            failed: None,
        }
    }

    /// A writer keeping the response in memory, for handlers called without a server.
    pub fn recorder() -> Self {
        Self::with_sink(Sink::Recorder)
    }

    pub(super) fn to_conn(conn: SharedWire, http11: bool, head_only: bool, accept_gzip: bool) -> Self {
        Self { http11, head_only, accept_gzip, ..Self::with_sink(Sink::Conn(conn)) }
    }

    pub fn headers(&self) -> &Headers {
        &self.headers
    }

    /// The response headers. Changes after the response has started don't reach the client.
    pub fn headers_mut(&mut self) -> &mut Headers {
        &mut self.headers
    }

    pub fn set_header(&mut self, name: &str, value: &str) {
        self.headers.set(name, value);
    }

    /// The status code sent or going to be sent.
    pub fn status(&self) -> u16 {
        self.status
    }

    /// The body written so far to a [`recorder`](Self::recorder).
    pub fn body(&self) -> &[u8] {
        &self.pending
    }

    /// Whether the status can't be changed any more.
    pub fn started(&self) -> bool {
        self.started
    }

    pub fn is_aborted(&self) -> bool {
        self.aborted
    }

    /// Sets the status code of the response.
    #[track_caller]
    pub fn write_header(&mut self, status: u16) {
        if self.aborted {
            logger::warnf_skipframes(
                "cannot write response headers with statusCode={status}, since the response connection has been aborted",
                format_args!(
                    "cannot write response headers with statusCode={status}, since the response connection has been aborted"
                ),
            );
        } else if self.started {
            logger::warnf_skipframes(
                "{}",
                format_args!("cannot write response headers with statusCode={status}, since they were already sent"),
            );
        } else {
            self.status = status;
            self.started = true;
        }
    }

    /// Go's `http.Error`: a plain text response with the given status.
    pub fn error(&mut self, message: &str, status: u16) {
        self.headers.remove("Content-Length");
        self.headers.set("Content-Type", "text/plain; charset=utf-8");
        self.headers.set("X-Content-Type-Options", "nosniff");
        self.write_header(status);
        let _ = self.write_all(message.as_bytes());
        let _ = self.write_all(b"\n");
    }

    fn check(&self) -> io::Result<()> {
        if self.aborted {
            return Err(io::Error::other("response connection is aborted"));
        }
        match self.failed {
            Some(kind) => Err(io::Error::new(kind, "cannot write the response")),
            None => Ok(()),
        }
    }

    fn body_allowed(&self) -> bool {
        !(self.status == 204 || self.status == 304 || self.status < 200)
    }

    /// The `Content-Length` set by the handler.
    fn announced_length(&self) -> Option<u64> {
        let length = self.headers.get("Content-Length")?.trim();
        length.bytes().all(|b| b.is_ascii_digit()).then(|| length.parse().ok()).flatten()
    }

    /// Whether the response should be compressed. `len` is the size of the body, if known.
    fn wants_gzip(&self, len: Option<usize>) -> bool {
        let announced = self.announced_length().filter(|&n| n > 0);
        // Like Go's wrapper, assumes that a body of unknown length is large enough.
        let is_large = match (announced, len) {
            (Some(n), _) => n >= GZIP_MIN_SIZE,
            (None, Some(n)) => n as u64 >= GZIP_MIN_SIZE,
            (None, None) => true,
        };
        self.accept_gzip
            && is_large
            && self.body_allowed()
            && !self.headers.contains("Content-Encoding")
            && !self.headers.contains("Content-Range")
            && is_compressible(self.headers.value("Content-Type"))
    }

    /// Whether so much of the request body is unread that the connection won't be kept.
    fn abandons_body(&self) -> bool {
        let Sink::Conn(conn) = &self.sink else { return false };
        let conn = conn.lock();
        conn.expect_continue || matches!(conn.framing, Framing::Length(n) if n >= MAX_DRAIN_BYTES)
    }

    /// Whether the head has been sent.
    pub(super) fn committed(&self) -> bool {
        self.committed
    }

    /// Appends the status line and the headers to `out`. `body` is used to detect the type.
    fn write_head(&mut self, out: &mut Vec<u8>, body: &[u8], content_length: Option<usize>) {
        use std::io::Write as _;
        // `body` isn't what the type describes if the handler has encoded it.
        let is_encoded = self.gzip.is_none() && !self.headers.value("Content-Encoding").is_empty();
        if self.body_allowed() && !body.is_empty() && !is_encoded && !self.headers.contains("Content-Type") {
            self.headers.set("Content-Type", detect_content_type(body));
        }
        let version = if self.http11 { "1.1" } else { "1.0" };
        let _ = match status_text(self.status) {
            "" => write!(out, "HTTP/{version} {} status code {}\r\n", self.status, self.status),
            text => write!(out, "HTTP/{version} {} {text}\r\n", self.status),
        };
        let mut skipped = vec!["Content-Length", "Transfer-Encoding", "Connection"];
        if self.status == 304 {
            skipped.push("Content-Type");
        }
        for (name, value) in self.headers.iter_bytes() {
            if skipped.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                continue;
            }
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(b": ");
            // A line break would split the header.
            out.extend(value.iter().map(|&b| if b == b'\r' || b == b'\n' { b' ' } else { b }));
            out.extend_from_slice(b"\r\n");
        }
        if !self.headers.contains("Date") {
            let _ = write!(out, "Date: {}\r\n", http_date(esm_runtime::clock::now_secs()));
        }
        if self.headers.has_token("Connection", "close") || self.abandons_body() {
            self.keep_alive = false;
        }
        // The length set by the handler counts, unless the body is compressed or turned out to be longer.
        let content_length = content_length.map(|n| n as u64);
        let content_length = self.announced_length().filter(|_| self.gzip.is_none()).max(content_length);
        match content_length {
            // The length of the body for `GET` isn't known.
            Some(0) if self.head_only && self.announced_length().is_none() => {}
            Some(n) if self.body_allowed() => {
                self.missing = (!self.head_only).then_some(n);
                let _ = write!(out, "Content-Length: {n}\r\n");
            }
            Some(_) => {}
            None if self.http11 => {
                self.chunked = true;
                out.extend(b"Transfer-Encoding: chunked\r\n");
            }
            // The end of an HTTP/1.0 body of unknown length is the end of the connection.
            None => self.keep_alive = false,
        }
        if !self.keep_alive && self.http11 {
            out.extend(b"Connection: close\r\n");
        } else if self.keep_alive && !self.http11 {
            out.extend(b"Connection: keep-alive\r\n");
        }
        out.extend(b"\r\n");
        self.committed = true;
        self.started = true;
    }

    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        let Sink::Conn(conn) = &self.sink else { return Ok(()) };
        let mut conn = conn.lock();
        conn.response_sent = true;
        conn.write_all(data).inspect_err(|e| {
            self.failed = Some(e.kind());
            self.keep_alive = false;
        })
    }

    /// Accounts for `len` sent bytes of a body whose length was announced.
    fn count_sent(&mut self, len: usize) -> io::Result<()> {
        let Some(missing) = &mut self.missing else { return Ok(()) };
        *missing = missing.checked_sub(len as u64).ok_or_else(|| {
            self.failed = Some(io::ErrorKind::InvalidData);
            self.keep_alive = false;
            io::Error::other("http: wrote more than the declared Content-Length")
        })?;
        Ok(())
    }

    /// Sends `data` as a chunk, preceded by `head`.
    fn send_chunk(&mut self, mut head: Vec<u8>, data: &[u8]) -> io::Result<()> {
        if self.head_only || data.is_empty() {
            return if head.is_empty() { Ok(()) } else { self.send(&head) };
        }
        if !self.chunked {
            self.count_sent(data.len())?;
            head.extend_from_slice(data);
            return self.send(&head);
        }
        head.extend_from_slice(format!("{:x}\r\n", data.len()).as_bytes());
        if data.len() > CHUNK_SIZE {
            // Large bodies aren't copied next to the chunk framing.
            self.send(&head)?;
            self.send(data)?;
            return self.send(b"\r\n");
        }
        head.extend_from_slice(data);
        head.extend_from_slice(b"\r\n");
        self.send(&head)
    }

    /// Sends the headers if needed, then `pending` and `data` as part of a streamed body.
    fn stream(&mut self, data: &[u8], sync: bool) -> io::Result<()> {
        let mut head = Vec::new();
        if !self.committed {
            let len = self.pending.len() + data.len();
            if self.wants_gzip((!sync).then_some(len)) {
                self.gzip = Some(Gzip::new());
                self.headers.set("Content-Encoding", "gzip");
            }
            let pending = std::mem::take(&mut self.pending);
            self.write_head(&mut head, if pending.is_empty() { data } else { &pending }, None);
            self.pending = pending;
        }
        let pending = std::mem::take(&mut self.pending);
        if let Some(mut gzip) = self.gzip.take() {
            let mut out = Vec::new();
            let flush = if sync { FlushCompress::Sync } else { FlushCompress::None };
            let result =
                gzip.write(&pending, &mut out, FlushCompress::None).and_then(|()| gzip.write(data, &mut out, flush));
            self.gzip = Some(gzip);
            result?;
            return self.send_chunk(head, &out);
        }
        if data.is_empty() {
            self.send_chunk(head, &pending)
        } else {
            if !pending.is_empty() || !head.is_empty() {
                self.send_chunk(head, &pending)?;
            }
            self.send_chunk(Vec::new(), data)
        }
    }

    /// Completes the response.
    pub(super) fn finish(&mut self) -> io::Result<()> {
        if self.aborted || matches!(self.sink, Sink::Recorder) {
            return Ok(());
        }
        self.check()?;
        if !self.committed {
            let mut body = std::mem::take(&mut self.pending);
            let mut head = Vec::new();
            if self.wants_gzip(Some(body.len())) {
                // The type is detected from the plain body.
                if !self.headers.contains("Content-Type") {
                    self.headers.set("Content-Type", detect_content_type(&body));
                }
                let mut out = Vec::with_capacity(body.len() / 2);
                Gzip::new().write(&body, &mut out, FlushCompress::Finish)?;
                self.headers.set("Content-Encoding", "gzip");
                self.headers.remove("Content-Length");
                body = out;
            }
            // A HEAD response announces the length of the GET one.
            let length = body.len();
            if !self.head_only && self.body_allowed() && self.announced_length().is_some_and(|n| n > length as u64) {
                // Only the end of the connection tells the client that the body is cut off.
                self.keep_alive = false;
            }
            self.write_head(&mut head, &body, Some(length));
            if !self.head_only && self.body_allowed() {
                head.extend(body);
            }
            return self.send(&head);
        }
        if let Some(mut gzip) = self.gzip.take() {
            let mut out = Vec::new();
            let pending = std::mem::take(&mut self.pending);
            gzip.write(&pending, &mut out, FlushCompress::Finish)?;
            self.send_chunk(Vec::new(), &out)?;
        } else {
            self.stream(&[], false)?;
        }
        if self.chunked && !self.head_only {
            self.send(b"0\r\n\r\n")?;
        }
        if self.missing.is_some_and(|n| n > 0) {
            self.keep_alive = false;
        }
        Ok(())
    }

    /// Breaks the connection so that the client notices the failure of a partly sent response:
    /// the last chunk is replaced with a plain message.
    pub fn abort(&mut self) {
        assert!(self.started, "BUG: abort can be called only after http response headers are sent");
        if self.aborted {
            return;
        }
        let message =
            b"\nthe connection has been aborted; see the last line in the response and/or in the server log for the reason\n";
        if matches!(self.sink, Sink::Recorder) {
            self.pending.extend_from_slice(message);
        } else if self.stream(&[], true).is_ok() {
            let _ = self.send(message);
        }
        self.gzip = None;
        self.keep_alive = false;
        self.aborted = true;
    }
}

impl Write for ResponseWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.check()?;
        self.started = true;
        if !self.body_allowed() {
            return Err(io::Error::other("http: request method or response status code does not allow body"));
        }
        if matches!(self.sink, Sink::Recorder) || self.pending.len() + buf.len() <= self.buffer_limit() {
            self.pending.extend_from_slice(buf);
        } else {
            self.stream(buf, false)?;
        }
        Ok(buf.len())
    }

    /// Sends everything written so far to the client.
    fn flush(&mut self) -> io::Result<()> {
        self.check()?;
        self.started = true;
        if matches!(self.sink, Sink::Recorder) {
            return Ok(());
        }
        // Like Go's gzip wrapper, which waits for some data to decide on the compression.
        if self.accept_gzip && !self.committed && self.pending.is_empty() {
            return Ok(());
        }
        self.stream(&[], true)
    }
}

impl ResponseWriter {
    fn buffer_limit(&self) -> usize {
        if self.committed { CHUNK_SIZE } else { BUFFER_SIZE }
    }
}

/// The content type filter of Go's gzip wrapper: compressed formats are skipped.
fn is_compressible(content_type: &str) -> bool {
    let ct = content_type.trim().to_ascii_lowercase();
    let contains = ["compress", "zip", "snappy", "lzma", "xz", "zstd", "brotli", "stuffit"];
    !(contains.iter().any(|s| ct.contains(s)) || ["video/", "audio/", "image/jp"].iter().any(|p| ct.starts_with(p)))
}

/// The part of Go's `http.DetectContentType` relevant for the served content.
fn detect_content_type(data: &[u8]) -> &'static str {
    let data = &data[..data.len().min(512)];
    let trimmed = data.trim_ascii_start();
    let is_tag = |tag: &str| {
        trimmed.len() > tag.len()
            && trimmed[..tag.len()].eq_ignore_ascii_case(tag.as_bytes())
            && matches!(trimmed[tag.len()], b' ' | b'>')
    };
    let html = [
        "<!DOCTYPE HTML",
        "<HTML",
        "<HEAD",
        "<SCRIPT",
        "<IFRAME",
        "<H1",
        "<DIV",
        "<FONT",
        "<TABLE",
        "<A",
        "<STYLE",
        "<TITLE",
        "<B",
        "<BODY",
        "<BR",
        "<P",
        "<!--",
    ];
    if html.iter().any(|t| is_tag(t)) {
        return "text/html; charset=utf-8";
    }
    if trimmed.starts_with(b"<?xml") {
        return "text/xml; charset=utf-8";
    }
    let magic: [(&[u8], &str); 6] = [
        (b"\x00\x00\x01\x00", "image/x-icon"),
        (b"\x89PNG\r\n\x1a\n", "image/png"),
        (b"\xff\xd8\xff", "image/jpeg"),
        (b"GIF8", "image/gif"),
        (b"\x1f\x8b\x08", "application/x-gzip"),
        (b"%PDF-", "application/pdf"),
    ];
    if let Some((_, ct)) = magic.iter().find(|(m, _)| data.starts_with(m)) {
        return ct;
    }
    let binary = data.iter().any(|&b| matches!(b, 0..=8 | 0x0b | 0x0e..=0x1a | 0x1c..=0x1f));
    if binary { "application/octet-stream" } else { "text/plain; charset=utf-8" }
}

/// Go's `http.StatusText`.
pub fn status_text(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        101 => "Switching Protocols",
        102 => "Processing",
        103 => "Early Hints",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        203 => "Non-Authoritative Information",
        204 => "No Content",
        205 => "Reset Content",
        206 => "Partial Content",
        207 => "Multi-Status",
        208 => "Already Reported",
        226 => "IM Used",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        305 => "Use Proxy",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        407 => "Proxy Authentication Required",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Request Entity Too Large",
        414 => "Request URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Requested Range Not Satisfiable",
        417 => "Expectation Failed",
        418 => "I'm a teapot",
        421 => "Misdirected Request",
        422 => "Unprocessable Entity",
        423 => "Locked",
        424 => "Failed Dependency",
        425 => "Too Early",
        426 => "Upgrade Required",
        428 => "Precondition Required",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        451 => "Unavailable For Legal Reasons",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        506 => "Variant Also Negotiates",
        507 => "Insufficient Storage",
        508 => "Loop Detected",
        510 => "Not Extended",
        511 => "Network Authentication Required",
        _ => "",
    }
}

/// The `Date` header format: `Mon, 02 Jan 2006 15:04:05 GMT`.
fn http_date(unix_secs: u64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let days = unix_secs / 86400;
    let secs = unix_secs % 86400;
    let (year, month, day) = crate::civil_date(days);
    format!(
        "{}, {day:02} {} {year} {:02}:{:02}:{:02} GMT",
        DAYS[(days % 7) as usize],
        MONTHS[month as usize - 1],
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_http_date() {
        assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(http_date(1_709_210_096), "Thu, 29 Feb 2024 12:34:56 GMT");
    }
}
