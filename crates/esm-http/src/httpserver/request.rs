use std::io::{self, Read};
use std::sync::Arc;
use std::time::Instant;

use anyhow::Result;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use crossbeam_channel::Receiver;

use super::multipart;
use crate::cancel::Canceler;
use crate::headers::Headers;
use crate::url::{Url, Values};
use crate::wire::SharedWire;

/// The largest urlencoded body parsed as a form, as in Go.
const MAX_FORM_SIZE: u64 = 10 << 20;

/// The body of a request. It is read from the connection as the handler consumes it.
#[derive(Default)]
pub enum Body {
    #[default]
    Empty,
    Bytes(io::Cursor<Vec<u8>>),
    Boxed(Box<dyn Read + Send>),
    Conn(ConnBody),
}

/// A handle to the body still on the wire.
pub struct ConnBody(pub(super) SharedWire);

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Body::Empty => Ok(0),
            Body::Bytes(b) => b.read(buf),
            Body::Boxed(b) => b.read(buf),
            Body::Conn(c) => c.0.lock().read_body(buf),
        }
    }
}

/// The limit set by [`Request::limit_body_reads`].
#[must_use]
pub struct ReadLimit(Option<SharedWire>);

impl Drop for ReadLimit {
    fn drop(&mut self) {
        let Some(wire) = &self.0 else { return };
        let mut wire = wire.lock();
        wire.deadline = None;
        // The deadline was applied before every read. If this fails, the connection is broken anyway.
        let _ = wire.stream.set_read_timeout(None);
        let _ = wire.stream.set_write_timeout(None);
    }
}

/// An incoming request, like Go's `http.Request`.
pub struct Request {
    pub method: String,
    /// The target; `url.path` is percent-decoded and has `-http.pathPrefix` removed.
    pub url: Url,
    pub request_uri: String,
    pub headers: Headers,
    pub host: String,
    pub remote_addr: String,
    /// HTTP/1.1 rather than 1.0.
    pub http11: bool,
    /// -1 if unknown.
    pub content_length: i64,
    pub body: Body,
    /// The parameters of the body; filled by `parse_form`.
    post_form: Option<Values>,
    /// The body parameters followed by the query parameters.
    form: Option<Values>,
    pub(super) shutdown: Option<Receiver<()>>,
    pub(super) fd: Option<esm_runtime::os::RawFd>,
}

impl Request {
    /// A request for handlers called without a server, like `httptest.NewRequest`.
    pub fn new(method: &str, target: &str) -> Result<Request> {
        let url = if target.starts_with('/') { Url::parse_request_uri(target)? } else { Url::parse(target)? };
        let host = if url.host.is_empty() { "example.com".to_owned() } else { url.host.clone() };
        Ok(Request {
            method: method.to_owned(),
            url,
            request_uri: target.to_owned(),
            headers: Headers::new(),
            host,
            remote_addr: "192.0.2.1:1234".to_owned(),
            http11: true,
            content_length: 0,
            body: Body::Empty,
            post_form: None,
            form: None,
            shutdown: None,
            fd: None,
        })
    }

    pub(super) fn from_parts(method: String, url: Url, request_uri: String, headers: Headers) -> Request {
        Request {
            method,
            url,
            request_uri,
            headers,
            host: String::new(),
            remote_addr: String::new(),
            http11: true,
            content_length: 0,
            body: Body::Empty,
            post_form: None,
            form: None,
            shutdown: None,
            fd: None,
        }
    }

    pub fn with_body(mut self, body: impl Into<Vec<u8>>) -> Self {
        let body = body.into();
        self.content_length = body.len() as i64;
        self.body = Body::Bytes(io::Cursor::new(body));
        self
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.add(name, value);
        self
    }

    pub fn path(&self) -> &str {
        &self.url.path
    }

    /// The first value of the header, or `""`.
    pub fn header(&self, name: &str) -> &str {
        self.headers.value(name)
    }

    pub fn set_basic_auth(&mut self, username: &str, password: &str) {
        let token = STANDARD.encode(format!("{username}:{password}"));
        self.headers.set("Authorization", &format!("Basic {token}"));
    }

    /// The credentials of the `Authorization: Basic` header.
    pub fn basic_auth(&self) -> Option<(String, String)> {
        let auth = self.headers.get("Authorization")?;
        let (scheme, token) = auth.split_at_checked(6)?;
        if !scheme.eq_ignore_ascii_case("Basic ") {
            return None;
        }
        let decoded = STANDARD.decode(token).ok()?;
        let decoded = String::from_utf8_lossy(&decoded);
        let (user, password) = decoded.split_once(':')?;
        Some((user.to_owned(), password.to_owned()))
    }

    /// Parses the query and, for `POST`, `PUT` and `PATCH` with a urlencoded type, the body
    /// (`ParseForm`). Consumes such a body. Runs once.
    pub fn parse_form(&mut self) -> Result<()> {
        if self.form.is_some() {
            return Ok(());
        }
        let mut result = Ok(());
        let mut post = Values::default();
        let content_type = self.headers.value("Content-Type").split(';').next().unwrap_or("").trim();
        if matches!(self.method.as_str(), "POST" | "PUT" | "PATCH")
            && content_type.eq_ignore_ascii_case("application/x-www-form-urlencoded")
        {
            let mut data = Vec::new();
            result = match (&mut self.body).take(MAX_FORM_SIZE + 1).read_to_end(&mut data) {
                Err(e) => Err(e.into()),
                Ok(_) if data.len() as u64 > MAX_FORM_SIZE => Err(anyhow::anyhow!("http: POST too large")),
                Ok(_) => post.parse_bytes_into(&data),
            };
        }
        let mut form = post.clone();
        let query = form.parse_into(&self.url.raw_query);
        self.post_form = Some(post);
        self.form = Some(form);
        result.and(query)
    }

    /// The first value of `key` in the body parameters or the query, or `""` (`FormValue`).
    ///
    /// As in Go, only this method reads a `multipart/form-data` body, and only if the form
    /// hasn't been parsed yet. Its values come after the query ones. Files are skipped.
    pub fn form_value(&mut self, key: &str) -> &str {
        self.parse_for_value();
        self.form.as_ref().map_or("", |f| f.get(key))
    }

    /// [`form_value`](Self::form_value) without replacing invalid UTF-8.
    pub fn form_value_bytes(&mut self, key: &str) -> &[u8] {
        self.parse_for_value();
        self.form.as_ref().map_or(b"", |f| f.get_bytes(key))
    }

    fn parse_for_value(&mut self) {
        if self.form.is_some() {
            return;
        }
        let _ = self.parse_form();
        let content_type = self.headers.value("Content-Type").to_owned();
        let Some(boundary) = multipart::boundary(&content_type) else { return };
        let mut data = Vec::new();
        let read = (&mut self.body).take(multipart::MAX_SIZE + 1).read_to_end(&mut data);
        if read.is_err() || data.len() as u64 > multipart::MAX_SIZE {
            return;
        }
        // A malformed body adds nothing.
        for (name, value) in multipart::parse(&data, &boundary).unwrap_or_default() {
            for values in [&mut self.form, &mut self.post_form].into_iter().flatten() {
                values.add_bytes(name.clone(), value.clone());
            }
        }
    }

    /// All the parameters, body ones first.
    pub fn form(&mut self) -> &Values {
        let _ = self.parse_form();
        self.form.get_or_insert_default()
    }

    /// The parameters of the body.
    pub fn post_form(&mut self) -> &Values {
        let _ = self.parse_form();
        self.post_form.get_or_insert_default()
    }

    /// The query parameters.
    pub fn query(&self) -> Values {
        self.url.query()
    }

    /// Whether the server is shutting down or the client has hung up, like a canceled context.
    pub fn is_canceled(&self) -> bool {
        self.canceler().is_canceled()
    }

    /// Lets others notice what [`is_canceled`](Self::is_canceled) does. Don't use it after the request is served.
    pub fn canceler(&self) -> Canceler {
        Canceler { client: self.fd, shutdown: self.shutdown.clone() }
    }

    /// Makes reads of the body from the connection fail after `deadline`, until the result is dropped. The
    /// connection can't be reused after such a failure. Don't write the response meanwhile.
    pub fn limit_body_reads(&self, deadline: Instant) -> ReadLimit {
        let Body::Conn(conn) = &self.body else { return ReadLimit(None) };
        conn.0.lock().deadline = Some(deadline);
        ReadLimit(Some(Arc::clone(&conn.0)))
    }

    /// A channel which gets disconnected when the server cancels the in-flight requests.
    pub fn cancel_channel(&self) -> Receiver<()> {
        self.shutdown.clone().unwrap_or_else(crossbeam_channel::never)
    }
}
