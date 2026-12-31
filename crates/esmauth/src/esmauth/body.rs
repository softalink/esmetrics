//! Buffering of request bodies.
use std::io::{self, Read};
use std::sync::Arc;

use anyhow::{Result, anyhow};
use esm_http::client::{self, BodyStream};
use esm_http::httpserver::{Body, with_status_code};
use esm_runtime::clock;
use esm_runtime::gofmt::format_duration;

use super::limiter::{Context, ContextError};
use super::metrics::{BUFFER_REQUEST_BODY_DURATION, REJECT_SLOW_CLIENT_REQUESTS};

/// The limits of `-requestBufferSize` and `-maxRequestBodySizeToRetry`.
#[derive(Clone, Copy, Debug)]
pub struct BufferSizes {
    /// How much of a body to read before proxying the request.
    pub buffer: i64,
    /// Longer bodies can't be sent to another backend.
    pub max_to_retry: i64,
}

/// The body of a request on its way to a backend.
///
/// It enables request retries when the whole body is buffered. It also prevents slow clients from reducing effective
/// server capacity, as the start of the body is read before the request takes a slot of the user.
pub enum RequestBody {
    None,
    /// The whole body.
    Complete {
        data: Arc<[u8]>,
        can_retry: bool,
    },
    /// The start of the body and what follows it. It can be sent once.
    Partial(BodyRest),
}

/// The part of a body to send once.
pub struct BodyRest {
    head: io::Cursor<Vec<u8>>,
    /// `None` after `close`.
    rest: Option<Box<dyn Read + Send>>,
    is_closed: bool,
}

impl BodyRest {
    /// Makes further reads fail, like closing the body in Go.
    pub fn close(&mut self) {
        self.rest = None;
        self.is_closed = true;
    }
}

impl Read for BodyRest {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.is_closed {
            return Err(io::Error::other("cannot read already closed request body"));
        }
        match self.head.read(buf)? {
            0 => self.rest.as_mut().map_or(Ok(0), |rest| rest.read(buf)),
            n => Ok(n),
        }
    }
}

impl RequestBody {
    /// Whether the body can be sent to another backend after a failure.
    pub fn can_retry(&self) -> bool {
        match self {
            RequestBody::None => true,
            RequestBody::Complete { can_retry, .. } => *can_retry,
            RequestBody::Partial(_) => false,
        }
    }

    /// A reader of the whole body. A body which can't be sent again is empty afterwards.
    pub fn take_reader(&mut self) -> BodyRest {
        let complete = |data: Vec<u8>| BodyRest { head: io::Cursor::new(data), rest: None, is_closed: false };
        match self {
            RequestBody::Complete { data, can_retry: true } => return complete(data.to_vec()),
            RequestBody::None => return complete(Vec::new()),
            _ => {}
        }
        match std::mem::replace(self, RequestBody::None) {
            RequestBody::Partial(rest) => rest,
            RequestBody::Complete { data, .. } => complete(data.to_vec()),
            RequestBody::None => complete(Vec::new()),
        }
    }

    /// Makes this the body of `request`. `content_length` is negative if unknown.
    pub(super) fn attach(&mut self, request: &mut client::Request, content_length: i64) {
        match self {
            RequestBody::None => {}
            RequestBody::Complete { data, .. } if content_length < 0 => {
                request.body_stream = Some(BodyStream::new(io::Cursor::new(Arc::clone(data)), None));
            }
            RequestBody::Complete { data, .. } => request.body = Some(Arc::clone(data)),
            RequestBody::Partial(_) => {
                let length = u64::try_from(content_length).ok();
                request.body_stream = Some(BodyStream::new(self.take_reader(), length));
            }
        }
    }
}

/// Reads the start of the body, as much as `sizes` tell, until the deadline of `ctx`.
pub fn buffer_request_body(ctx: &Context, body: Body, sizes: BufferSizes, user_name: &str) -> Result<RequestBody> {
    if matches!(body, Body::Empty) {
        return Ok(RequestBody::None);
    }
    let max_size = u64::try_from(sizes.buffer.max(sizes.max_to_retry)).unwrap_or(0);
    let mut body: Box<dyn Read + Send> = Box::new(body);
    if max_size == 0 {
        // Request buffering is disabled.
        let head = io::Cursor::new(Vec::new());
        return Ok(RequestBody::Partial(BodyRest { head, rest: Some(body), is_closed: false }));
    }

    let start = clock::monotonic_nanos();
    let mut buf = Vec::new();
    let result = (&mut body).take(max_size).read_to_end(&mut buf);
    BUFFER_REQUEST_BODY_DURATION.update_duration(start);
    if let Err(err) = result {
        if ctx.err() == Some(ContextError::DeadlineExceeded) {
            REJECT_SLOW_CLIENT_REQUESTS.inc();
            let elapsed = std::time::Duration::from_nanos((clock::monotonic_nanos() - start).unsigned_abs());
            let err = anyhow!(
                "reject request from the user {user_name} because the request body couldn't be read in -maxQueueDuration={}; read {} bytes in {}",
                format_duration(ctx.timeout()),
                buf.len(),
                format_duration(std::time::Duration::from_secs(elapsed.as_secs()))
            );
            return Err(with_status_code(err, 408));
        }
        return Err(with_status_code(anyhow!("cannot read request body: {err}"), 400));
    }
    if (buf.len() as u64) < max_size {
        // The full request body has been already read into buf.
        let can_retry = i64::try_from(buf.len()).is_ok_and(|len| len <= sizes.max_to_retry) && sizes.max_to_retry > 0;
        return Ok(RequestBody::Complete { data: buf.into(), can_retry });
    }
    Ok(RequestBody::Partial(BodyRest { head: io::Cursor::new(buf), rest: Some(body), is_closed: false }))
}
