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

/// Whether the lines of trailers may end with a bare LF.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BareLf {
    /// For requests: a proxy in front may see another end of the message.
    Rejected,
    /// For responses, as in Go.
    Accepted,
}

/// The length of the trailers at the start of `buf` with the empty line which ends them; `None` if more data is
/// needed. Apart from `bare_lf`, the checks are those of Go's `textproto.ReadMIMEHeader`.
pub fn trailers_len(buf: &[u8], bare_lf: BareLf) -> io::Result<Option<usize>> {
    if buf.starts_with(b"\r\n") {
        return Ok(Some(2));
    }
    let head = &buf[..buf.len().min(MAX_CHUNK_LINE)];
    // Go waits for this, too, before it looks at the lines.
    let end = head.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4);
    let block = &head[..end.unwrap_or(head.len())];
    let is_bare_lf = |(i, &b): (usize, &u8)| b == b'\n' && (i == 0 || block[i - 1] != b'\r');
    if bare_lf == BareLf::Rejected && block.iter().enumerate().any(is_bare_lf) {
        return Err(malformed("trailer line ends with bare LF"));
    }
    if end.is_some() {
        return check_trailers(block).map(Some);
    }
    if buf.len() >= MAX_CHUNK_LINE {
        return Err(malformed("http: suspiciously long trailer after chunked body"));
    }
    Ok(None)
}

/// Checks a block holding an empty line. Returns the length up to the first one; what follows isn't a trailer.
fn check_trailers(block: &[u8]) -> io::Result<usize> {
    let bad = || malformed("malformed MIME header line");
    let mut len = 0;
    for (i, line) in block.split_inclusive(|&b| b == b'\n').enumerate() {
        len += line.len();
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            break;
        }
        let value = if matches!(line[0], b' ' | b'\t') {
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
    Ok(len)
}
