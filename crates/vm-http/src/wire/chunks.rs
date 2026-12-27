//! The lines of the chunked encoding, with the checks of Go's `chunkedReader`.
use std::io;

use super::malformed;

/// The size of Go's read buffer, which bounds a chunk size line and the trailers.
pub const MAX_CHUNK_LINE: usize = 4 * 1024;
/// How much chunk framing beyond its allowance a body may have, as in Go.
const MAX_CHUNK_EXCESS: u64 = 16 * 1024;

/// Parses the size lines of the chunks of one body.
#[derive(Default)]
pub struct ChunkSizes {
    /// The framing bytes not justified by the data they carry.
    excess: u64,
}

impl ChunkSizes {
    /// The size in `line`, which is given with its line break.
    pub fn parse(&mut self, line: &[u8]) -> io::Result<u64> {
        let line = match line.iter().position(|&b| b == b'\r') {
            None => return Err(malformed("chunked line ends with bare LF")),
            Some(cr) if &line[cr..] != b"\r\n" => return Err(malformed("invalid CR in chunked line")),
            Some(cr) if cr >= MAX_CHUNK_LINE => return Err(malformed("header line too long")),
            Some(cr) => &line[..cr],
        };
        let overhead = line.len() as u64 + 2;
        let mut size = line;
        while let [head @ .., b' ' | b'\t'] = size {
            size = head;
        }
        let size = size.split(|&b| b == b';').next().unwrap_or_default();
        if size.is_empty() {
            return Err(malformed("empty hex number for chunk length"));
        }
        if !size.iter().all(u8::is_ascii_hexdigit) {
            return Err(malformed("invalid byte in chunk length"));
        }
        let size = std::str::from_utf8(size)
            .ok()
            .filter(|s| s.len() <= 16)
            .and_then(|s| u64::from_str_radix(s, 16).ok())
            .ok_or_else(|| malformed("http chunk length too large"))?;
        // A chunk may have 16 bytes of framing plus twice its data.
        let allowed = size.saturating_mul(2).saturating_add(16);
        self.excess = (self.excess + overhead).saturating_sub(allowed);
        if self.excess > MAX_CHUNK_EXCESS {
            return Err(malformed("chunked encoding contains too much non-data"));
        }
        Ok(size)
    }
}

/// Checks the two bytes after the data of a chunk.
pub fn check_chunk_end(end: &[u8]) -> io::Result<()> {
    if end == b"\r\n" { Ok(()) } else { Err(malformed("malformed chunked encoding")) }
}

/// The length of the trailers at the start of `buf` with the empty line which ends them; `None` if more data is
/// needed. The checks are those of Go's `textproto.ReadMIMEHeader`, but every line must end with CRLF: Go
/// accepts a bare LF, where a proxy in front may see another end of the message.
pub fn trailers_len(buf: &[u8]) -> io::Result<Option<usize>> {
    if buf.starts_with(b"\r\n") {
        return Ok(Some(2));
    }
    let head = &buf[..buf.len().min(MAX_CHUNK_LINE)];
    let end = head.windows(4).position(|w| w == b"\r\n\r\n");
    let lines = &head[..end.map_or(head.len(), |i| i + 2)];
    if lines.iter().enumerate().any(|(i, &b)| b == b'\n' && (i == 0 || lines[i - 1] != b'\r')) {
        return Err(malformed("trailer line ends with bare LF"));
    }
    if end.is_some() {
        check_trailers(lines)?;
        return Ok(Some(lines.len() + 2));
    }
    if buf.len() >= MAX_CHUNK_LINE {
        return Err(malformed("http: suspiciously long trailer after chunked body"));
    }
    Ok(None)
}

/// Checks the names and values in lines which end with CRLF.
fn check_trailers(lines: &[u8]) -> io::Result<()> {
    let bad = || malformed("malformed MIME header line");
    for (i, line) in lines.split_inclusive(|&b| b == b'\n').enumerate() {
        let line = line.strip_suffix(b"\r\n").ok_or_else(bad)?;
        let value = if matches!(line.first(), Some(b' ' | b'\t')) {
            // A continuation of the previous line.
            if i == 0 {
                return Err(bad());
            }
            line
        } else {
            let colon = line.iter().position(|&b| b == b':').ok_or_else(bad)?;
            let name = |b: &u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~ ".contains(b);
            if colon == 0 || !line[..colon].iter().all(name) {
                return Err(bad());
            }
            &line[colon + 1..]
        };
        if value.iter().any(|&b| b != b'\t' && (b < b' ' || b == 0x7f)) {
            return Err(bad());
        }
    }
    Ok(())
}
