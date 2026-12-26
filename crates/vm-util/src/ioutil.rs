//! `lib/ioutil`.
use std::io::{self, Read, Take};

/// Returns a reader of up to `n` bytes from `r`.
pub fn get_limited_reader<R: Read>(r: R, n: u64) -> Take<R> {
    r.take(n)
}

/// A reader with [`FirstByteReader::wait_for_data`], which postpones resource allocations
/// until the next chunk of data arrives.
pub struct FirstByteReader<R> {
    r: R,
    first_chunk: [u8; 16],
    first_chunk_len: usize,
    first_chunk_err: Option<io::Error>,
    first_chunk_read: bool,
}

/// Wraps `r` into a [`FirstByteReader`].
pub fn get_first_byte_reader<R: Read>(r: R) -> FirstByteReader<R> {
    FirstByteReader { r, first_chunk: [0; 16], first_chunk_len: 0, first_chunk_err: None, first_chunk_read: false }
}

impl<R: Read> FirstByteReader<R> {
    /// Waits for the next chunk of data from the wrapped reader.
    pub fn wait_for_data(&mut self) {
        if !self.first_chunk_read {
            match self.r.read(&mut self.first_chunk) {
                Ok(n) => self.first_chunk_len = n,
                Err(err) => self.first_chunk_err = Some(err),
            }
            self.first_chunk_read = true;
        }
    }
}

impl<R: Read> Read for FirstByteReader<R> {
    fn read(&mut self, p: &mut [u8]) -> io::Result<usize> {
        let mut n = 0;
        if self.first_chunk_read {
            if let Some(err) = self.first_chunk_err.take() {
                self.first_chunk_read = false;
                return Err(err);
            }
            n = self.first_chunk_len.min(p.len());
            p[..n].copy_from_slice(&self.first_chunk[..n]);
            if n < self.first_chunk_len {
                self.first_chunk.copy_within(n..self.first_chunk_len, 0);
                self.first_chunk_len -= n;
                return Ok(n);
            }
            self.first_chunk_len = 0;
            self.first_chunk_read = false;
            if n > 0 || p.is_empty() {
                // Return the buffered data now: reading more could block or fail.
                return Ok(n);
            }
        }
        Ok(n + self.r.read(&mut p[n..])?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_byte_reader_returns_all_data() {
        let data: Vec<u8> = (0..100).collect();
        let mut r = get_first_byte_reader(&data[..]);
        r.wait_for_data();
        let mut head = [0; 5];
        r.read_exact(&mut head).unwrap();
        let mut rest = head.to_vec();
        r.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, data);
    }
}
