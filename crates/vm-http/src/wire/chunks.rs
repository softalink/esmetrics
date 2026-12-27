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
