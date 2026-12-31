//! Sending request bodies which are read while they are sent.
use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use esm_runtime::os;

use super::BodyStream;
use super::transport::parse_head;
use crate::cancel::Canceler;
use crate::wire::Wire;

const CHUNK_SIZE: usize = 16 * 1024;
/// How long to wait for a response when the socket is readable.
const POLL_TIMEOUT: Duration = Duration::from_millis(1);
/// A server which sent this much of a head has responded, even if the head goes on.
const MAX_POLLED_HEAD: usize = 64 * 1024;

/// Why a request wasn't sent.
pub(super) enum SendError {
    /// Reading its body failed.
    Body(io::Error),
    Connection(io::Error),
}

impl From<io::Error> for SendError {
    fn from(e: io::Error) -> Self {
        SendError::Connection(e)
    }
}

/// How much of a request was sent.
#[derive(PartialEq)]
pub(super) enum Sent {
    All,
    /// The server has responded before the end of the body.
    Partly,
}

/// Whether the server has sent the head of its response, or has closed the connection.
fn has_response(wire: &mut Wire) -> io::Result<bool> {
    let deadline = wire.deadline;
    let result = poll_response(wire);
    wire.deadline = deadline;
    // Without a deadline the socket must not keep the short one.
    wire.stream.set_read_timeout(None)?;
    wire.stream.set_write_timeout(None)?;
    result
}

fn poll_response(wire: &mut Wire) -> io::Result<bool> {
    loop {
        // A readable TLS connection may hold nothing but session tickets.
        wire.deadline = Some(Instant::now() + POLL_TIMEOUT);
        match wire.fill() {
            Ok(0) => return Ok(true),
            Ok(_) => {}
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => return Ok(false),
            Err(e) => return Err(e),
        }
        loop {
            match parse_head(wire.buffered()) {
                // The response comes after interim ones such as `100 Continue`.
                Ok(Some((head, len))) if head.is_interim() => wire.pos += len,
                Ok(None) if wire.buffered().len() < MAX_POLLED_HEAD => break,
                // The caller reads the rest, and reports a malformed head.
                Ok(_) | Err(_) => return Ok(true),
            }
        }
        // The socket doesn't tell about data which the TLS layer holds already.
        if !wire.stream.has_buffered_data() {
            return Ok(false);
        }
    }
}

/// Writes `data` unless the server responds first.
fn write_unless_answered(wire: &mut Wire, data: &[u8], cancel: &Canceler) -> io::Result<Sent> {
    let fd = wire.stream.raw_fd();
    for part in data.chunks(CHUNK_SIZE) {
        // The socket is writable once a third of its buffer is free, which is more than a part.
        loop {
            let events = cancel.wait(fd, os::POLLIN | os::POLLOUT, wire.deadline)?;
            if events & os::POLLIN != 0 && has_response(wire)? {
                return Ok(Sent::Partly);
            }
            if events & !os::POLLIN != 0 {
                break;
            }
        }
        wire.write_all(part)?;
    }
    Ok(Sent::All)
}

/// Sends `head` and the body.
pub(super) fn send(wire: &mut Wire, head: Vec<u8>, body: &BodyStream, cancel: &Canceler) -> Result<Sent, SendError> {
    let mut reader = body.reader.lock();
    let mut out = head;
    let mut left = body.content_length;
    let mut chunk = vec![0; CHUNK_SIZE];
    loop {
        let n = loop {
            match reader.read(&mut chunk) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                result => break result.map_err(SendError::Body)?,
            }
        };
        match &mut left {
            Some(left) => {
                *left = left.checked_sub(n as u64).ok_or_else(|| wrong_length(body))?;
                if n == 0 && *left > 0 {
                    return Err(wrong_length(body));
                }
                out.extend_from_slice(&chunk[..n]);
            }
            None => {
                // The empty chunk ends the body.
                write!(out, "{n:x}\r\n")?;
                out.extend_from_slice(&chunk[..n]);
                out.extend_from_slice(b"\r\n");
            }
        }
        if write_unless_answered(wire, &out, cancel)? == Sent::Partly {
            return Ok(Sent::Partly);
        }
        if n == 0 {
            return Ok(Sent::All);
        }
        out.clear();
    }
}

fn wrong_length(body: &BodyStream) -> SendError {
    let expected = body.content_length.unwrap_or_default();
    let message = format!("http: the length of the request body differs from the declared {expected} bytes");
    SendError::Body(io::Error::new(io::ErrorKind::InvalidData, message))
}
