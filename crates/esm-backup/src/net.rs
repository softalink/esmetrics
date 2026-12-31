//! HTTP clients whose requests are interrupted when a context is canceled.
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, select};
use esm_http::client::{Client, Proxy, Request, Response};
use esm_http::httputil::new_transport;
use esm_http::netutil::{BoxStream, DialError, DialFunc, Stream};
use esm_http::tls::TlsConfig;
use esm_runtime::os::RawFd;

use crate::Context;
use crate::context::Canceled;

/// Closes the socket after it was removed from the context.
struct Tracked {
    conn: BoxStream,
    id: u64,
    ctx: Context,
}

impl Drop for Tracked {
    fn drop(&mut self) {
        self.ctx.remove_socket(self.id);
    }
}

impl Read for Tracked {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.conn.read(buf)
    }
}

impl Write for Tracked {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.conn.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.conn.flush()
    }
}

impl Stream for Tracked {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.conn.set_read_timeout(timeout)
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.conn.set_write_timeout(timeout)
    }

    fn raw_fd(&self) -> RawFd {
        self.conn.raw_fd()
    }

    fn handshake(&mut self, deadline: Instant) -> io::Result<()> {
        self.conn.handshake(deadline)
    }

    fn close_notify(&mut self) {
        self.conn.close_notify();
    }
}

/// Wraps `dial`, so that its connections are shut down when `ctx` is canceled.
pub(crate) fn cancelable(ctx: &Context, dial: DialFunc) -> DialFunc {
    let ctx = ctx.clone();
    Arc::new(move |addr: &str, timeout: Duration| {
        let error = |source| DialError { network: "tcp", addr: Some(addr.to_owned()), source };
        let canceled = || error(io::Error::other(Canceled));
        if ctx.is_canceled() {
            return Err(canceled());
        }
        // A connect can't be interrupted, so it runs aside and is abandoned on cancel. The abandoned thread ends
        // within the timeout.
        let (done, result) = bounded(1);
        let (dial, target) = (dial.clone(), addr.to_owned());
        std::thread::Builder::new()
            .name("backup-dial".into())
            .spawn(move || drop(done.send(dial(&target, timeout))))
            .map_err(error)?;
        let conn = select! {
            recv(result) -> res => res.map_err(|_| canceled())??,
            recv(ctx.done()) -> _ => return Err(canceled()),
        };
        let id = ctx.add_socket(conn.raw_fd()).ok_or_else(canceled)?;
        Ok(Box::new(Tracked { conn, id, ctx: ctx.clone() }) as BoxStream)
    })
}

/// The idle connections for each host. It should be at least the number of workers.
const MAX_IDLE_CONNS_PER_HOST: usize = 100;

/// A client for the API of an object storage. Redirects are returned to the caller.
#[derive(Clone)]
pub(crate) struct HttpClient {
    client: Client,
    /// Ignores the proxy of the environment.
    direct: Client,
    pub ctx: Context,
}

impl HttpClient {
    pub fn new(ctx: &Context, metrics_prefix: &str, tls: TlsConfig) -> Self {
        let mut transport = new_transport(metrics_prefix);
        transport.dial = cancelable(ctx, transport.dial);
        transport.tls = Arc::new(tls);
        transport.max_idle_conns_per_host = MAX_IDLE_CONNS_PER_HOST;
        // Objects must arrive as they are stored.
        transport.disable_compression = true;
        let new_client = |transport| {
            let mut client = Client::new(Arc::new(transport));
            client.follow_redirects = false;
            client
        };
        let mut direct = transport.clone();
        direct.proxy = Proxy::None;
        Self { client: new_client(transport), direct: new_client(direct), ctx: ctx.clone() }
    }

    /// Sends `request` once. Fails with [`Canceled`] if the context is canceled meanwhile.
    pub fn send(&self, request: Request) -> anyhow::Result<Response> {
        self.ctx.check()?;
        let client = if is_metadata_host(request.url.hostname()) { &self.direct } else { &self.client };
        client.send(request).or_else(|e| self.ctx.check().and(Err(e)))
    }

    /// Sends `request` with a time limit and reads the response.
    pub fn fetch(&self, mut request: Request, timeout: Duration) -> anyhow::Result<(Response, Vec<u8>)> {
        request.deadline = Some(Instant::now() + timeout);
        let mut response = self.send(request)?;
        let mut body = Vec::new();
        let limit = &mut (&mut response.body).take(MAX_CONTROL_RESPONSE_SIZE + 1);
        limit.read_to_end(&mut body)?;
        if body.len() as u64 > MAX_CONTROL_RESPONSE_SIZE {
            anyhow::bail!("too big response; it exceeds {MAX_CONTROL_RESPONSE_SIZE} bytes");
        }
        Ok((response, body))
    }
}

/// Whether `host` is a metadata service of a cloud. It is reachable only directly, and its answers have credentials,
/// which a proxy must not see.
fn is_metadata_host(host: &str) -> bool {
    host.starts_with("169.254.") || matches!(host, "fd00:ec2::23" | "fd00:ec2::254" | "metadata.google.internal")
}

/// The maximum size of responses other than objects. A page of a listing takes about 1 MB.
const MAX_CONTROL_RESPONSE_SIZE: u64 = 64 * 1024 * 1024;

/// Reads the body of a response which isn't an object.
pub(crate) fn read_body(response: &mut Response) -> io::Result<Vec<u8>> {
    let mut body = Vec::new();
    (&mut response.body).take(MAX_CONTROL_RESPONSE_SIZE).read_to_end(&mut body)?;
    Ok(body)
}

/// Reads up to `size` bytes from `r`; fewer only at its end.
pub(crate) fn read_chunk(r: &mut dyn Read, size: usize) -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    r.take(size as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

/// Why [`copy_body`] failed, with the size of the data copied before.
pub(crate) enum CopyError {
    Read(io::Error, u64),
    Write(io::Error),
}

impl CopyError {
    pub fn into_io(self) -> io::Error {
        match self {
            CopyError::Read(e, _) | CopyError::Write(e) => e,
        }
    }
}

/// Copies the body of an object to `w`, calling `seen` for all the data.
pub(crate) fn copy_with(body: &mut dyn Read, w: &mut dyn Write, mut seen: impl FnMut(&[u8])) -> Result<u64, CopyError> {
    let mut buf = vec![0; 256 * 1024];
    let mut total = 0;
    loop {
        let n = match body.read(&mut buf) {
            Ok(0) => return Ok(total),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(CopyError::Read(e, total)),
        };
        w.write_all(&buf[..n]).map_err(CopyError::Write)?;
        seen(&buf[..n]);
        total += n as u64;
    }
}

/// Copies the body of an object to `w`.
pub(crate) fn copy_body(body: &mut dyn Read, w: &mut dyn Write) -> io::Result<u64> {
    copy_with(body, w, |_| {}).map_err(CopyError::into_io)
}

/// Whether an error of a request may go away: it is a failure of the connection, but not a missing host or a cancel.
pub(crate) fn is_retryable_send_error(e: &anyhow::Error) -> bool {
    if e.is::<Canceled>() {
        return false;
    }
    let text = format!("{e:#}");
    !["Name or service not known", "No address associated with hostname"].iter().any(|s| text.contains(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_hosts() {
        for host in ["169.254.169.254", "169.254.170.2", "fd00:ec2::254", "metadata.google.internal"] {
            assert!(is_metadata_host(host), "{host}");
        }
        for host in ["127.0.0.1", "s3.eu-west-1.amazonaws.com", "169.25.4.1", ""] {
            assert!(!is_metadata_host(host), "{host}");
        }
    }
}
