use std::fmt;
use std::io::{self, Read};

use vm_runtime::clock;

/// The maximum size of a single line returned by [`read_lines_block`].
pub(super) const MAX_LINE_SIZE: usize = 256 * 1024;

/// Default size in bytes of a single block returned by [`read_lines_block`].
const DEFAULT_BLOCK_SIZE: usize = 64 * 1024;

/// The error of [`read_lines_block`]; `Eof` is Go's `io.EOF`.
#[derive(Debug)]
pub enum ReadLinesError {
    Eof,
    Other(anyhow::Error),
}

impl fmt::Display for ReadLinesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Eof => f.write_str("EOF"),
            Self::Other(e) => write!(f, "{e:#}"),
        }
    }
}

/// [`read_lines_block_ext`] with the default maximum line length.
pub fn read_lines_block(
    r: &mut (impl Read + ?Sized),
    dst: &mut Vec<u8>,
    tail: &mut Vec<u8>,
) -> Result<(), ReadLinesError> {
    read_lines_block_ext(r, dst, tail, MAX_LINE_SIZE)
}

/// Reads a block of lines delimited by `\n` from `tail` and `r` into `dst`, without the last `\n`.
/// Trailing bytes after the last newline are put into `tail`.
pub fn read_lines_block_ext(
    r: &mut (impl Read + ?Sized),
    dst: &mut Vec<u8>,
    tail: &mut Vec<u8>,
    max_line_len: usize,
) -> Result<(), ReadLinesError> {
    let start_time = clock::monotonic_nanos();
    dst.clear();
    let mut cap = dst.capacity().max(DEFAULT_BLOCK_SIZE);
    dst.extend_from_slice(tail);
    tail.clear();
    // `dst` is kept zero-filled up to `cap`, so every byte is zeroed once per call.
    let mut len = dst.len();
    let res = loop {
        cap = cap.max(len);
        if dst.len() < cap {
            dst.reserve_exact(cap - dst.len());
            dst.resize(cap, 0);
        }
        let n = match r.read(&mut dst[len..]) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if is_eof_like(&e) => 0,
            Err(e) => {
                let secs = (clock::monotonic_nanos() - start_time) as f64 / 1e9;
                let msg = format!("cannot read a block of data in {secs:.3}s");
                break Err(ReadLinesError::Other(anyhow::Error::new(e).context(msg)));
            }
        };
        if n == 0 {
            // A missing newline at the end of the stream is OK: EOF is returned by the next call.
            break if len == 0 { Err(ReadLinesError::Eof) } else { Ok(()) };
        }
        let start = len;
        len += n;
        // Search for the last newline in the new data and put the rest into tail.
        let Some(nn) = memrchr(b'\n', &dst[start..len]) else {
            if len > max_line_len {
                break Err(ReadLinesError::Other(anyhow::anyhow!("too long line: more than {max_line_len} bytes")));
            }
            if cap < 2 * len {
                cap *= 2;
            }
            continue;
        };
        tail.extend_from_slice(&dst[start + nn + 1..len]);
        len = start + nn;
        break Ok(());
    };
    dst.truncate(len);
    res
}

fn memrchr(c: u8, s: &[u8]) -> Option<usize> {
    // SAFETY: the pointer and length describe the live slice `s`.
    let p = unsafe { libc::memrchr(s.as_ptr().cast(), i32::from(c), s.len()) };
    (!p.is_null()).then(|| p as usize - s.as_ptr() as usize)
}

fn is_eof_like(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset)
}

#[cfg(test)]
mod tests;
