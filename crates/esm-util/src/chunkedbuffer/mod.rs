//! `lib/chunkedbuffer`: an in-memory buffer which stores big volumes of data in fixed-size chunks
//! in order to reduce memory fragmentation and waste.
use std::io::{self, Read, Write};

use crate::pool::Pool;

#[cfg(test)]
mod tests;

const CHUNK_SIZE: usize = 4 * 1024;

type Chunk = Box<[u8; CHUNK_SIZE]>;

static CHUNKS: Pool<Chunk> = Pool::new(1024);
static BUFFERS: Pool<Buffer> = Pool::new(64);

/// Returns a buffer from the pool. Return it via [`put`].
pub fn get() -> Buffer {
    BUFFERS.get_or(Buffer::default)
}

/// Returns `cb` to the pool.
pub fn put(mut cb: Buffer) {
    cb.reset();
    BUFFERS.put(cb);
}

/// A chunked byte buffer.
#[derive(Default)]
pub struct Buffer {
    chunks: Vec<Chunk>,
    /// The write offset in the last chunk.
    offset: usize,
}

impl Buffer {
    /// Resets the buffer and releases its chunks for reuse.
    pub fn reset(&mut self) {
        for chunk in self.chunks.drain(..) {
            CHUNKS.put(chunk);
        }
        self.offset = 0;
    }

    /// Returns the number of bytes occupied by the buffer.
    pub fn size_bytes(&self) -> usize {
        self.chunks.len() * CHUNK_SIZE
    }

    pub fn len(&self) -> usize {
        match self.chunks.len() {
            0 => 0,
            n => (n - 1) * CHUNK_SIZE + self.offset,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn must_write(&mut self, mut p: &[u8]) {
        while !p.is_empty() {
            if self.chunks.is_empty() || self.offset == CHUNK_SIZE {
                self.chunks.push(CHUNKS.get_or(|| Box::new([0; CHUNK_SIZE])));
                self.offset = 0;
            }
            let dst = &mut self.chunks.last_mut().expect("a chunk was just ensured")[self.offset..];
            let n = dst.len().min(p.len());
            dst[..n].copy_from_slice(&p[..n]);
            self.offset += n;
            p = &p[n..];
        }
    }

    /// Reads `p.len()` bytes at offset `off`. Panics if they are out of range.
    pub fn must_read_at(&self, mut p: &mut [u8], off: u64) {
        let mut chunk_idx = (off / CHUNK_SIZE as u64) as usize;
        let mut offset = (off % CHUNK_SIZE as u64) as usize;
        while !p.is_empty() {
            let src = &self.chunks[chunk_idx][offset..];
            let n = src.len().min(p.len());
            p[..n].copy_from_slice(&src[..n]);
            p = &mut p[n..];
            chunk_idx += 1;
            offset = 0;
        }
    }

    /// Appends all the data from `r` until EOF.
    pub fn read_from(&mut self, r: &mut impl Read) -> io::Result<u64> {
        let mut b = [0; 16 * 1024];
        let mut bytes_read = 0;
        loop {
            match r.read(&mut b) {
                Ok(0) => return Ok(bytes_read),
                Ok(n) => {
                    self.must_write(&b[..n]);
                    bytes_read += n as u64;
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err),
            }
        }
    }

    /// Writes the data to `w` with a single `write` call per chunk; a short write is an error.
    ///
    /// Returns the number of written bytes together with the result.
    pub fn write_to(&self, w: &mut impl Write) -> (u64, io::Result<()>) {
        let mut total = 0;
        let len = self.len();
        for (i, chunk) in self.chunks.iter().enumerate() {
            let want = (len - i * CHUNK_SIZE).min(CHUNK_SIZE);
            match w.write(&chunk[..want]) {
                Ok(n) => {
                    total += n as u64;
                    if n != want {
                        let msg = format!("unexpected number of bytes written; got {n}; want {want}");
                        return (total, Err(io::Error::new(io::ErrorKind::WriteZero, msg)));
                    }
                }
                Err(err) => return (total, Err(err)),
            }
        }
        (total, Ok(()))
    }

    /// Writes the contents to `w`, which cannot return errors.
    pub fn must_write_to(&self, w: &mut impl Write) {
        if let (_, Err(err)) = self.write_to(w) {
            esm_runtime::panicf!("BUG: unexpected error writing Buffer data to the provided writer: {err}");
        }
    }

    /// Returns the buffer path.
    pub fn path(&self) -> String {
        format!("Buffer/{:p}/mem", self)
    }

    /// Does nothing: the buffer may still be read after closing.
    pub fn must_close(&self) {}

    /// Returns a reader of the data stored in the buffer.
    pub fn new_reader(&self) -> Reader<'_> {
        Reader { cb: self, offset: 0 }
    }
}

impl Write for Buffer {
    fn write(&mut self, p: &[u8]) -> io::Result<usize> {
        self.must_write(p);
        Ok(p.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A reader of a [`Buffer`].
pub struct Reader<'a> {
    cb: &'a Buffer,
    offset: usize,
}

impl Reader<'_> {
    pub fn path(&self) -> String {
        self.cb.path()
    }

    pub fn must_close(self) {}
}

impl Read for Reader<'_> {
    fn read(&mut self, p: &mut [u8]) -> io::Result<usize> {
        let remaining = self.cb.len() - self.offset;
        let chunk_offset = self.offset % CHUNK_SIZE;
        let n = p.len().min(remaining).min(CHUNK_SIZE - chunk_offset);
        if n > 0 {
            let chunk = &self.cb.chunks[self.offset / CHUNK_SIZE];
            p[..n].copy_from_slice(&chunk[chunk_offset..chunk_offset + n]);
            self.offset += n;
        }
        Ok(n)
    }
}
