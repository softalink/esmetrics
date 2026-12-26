use std::io::{self, Read, Write};

use crate::pool::Pool;

/// A simple byte buffer.
#[derive(Debug, Default)]
pub struct ByteBuffer {
    /// The underlying bytes.
    pub b: Vec<u8>,
}

impl ByteBuffer {
    /// Returns a unique id for the buffer.
    pub fn path(&self) -> String {
        format!("ByteBuffer/{:p}/mem", self)
    }

    pub fn reset(&mut self) {
        self.b.clear();
    }

    pub fn len(&self) -> usize {
        self.b.len()
    }

    pub fn is_empty(&self) -> bool {
        self.b.is_empty()
    }

    pub fn must_write(&mut self, p: &[u8]) {
        self.b.extend_from_slice(p);
    }

    /// Grows the capacity, so `n` bytes can be appended without reallocations.
    pub fn grow(&mut self, n: usize) {
        self.b.reserve(n);
    }

    /// Writes the contents to `w`.
    pub fn write_to(&self, w: &mut impl Write) -> io::Result<u64> {
        w.write_all(&self.b)?;
        Ok(self.b.len() as u64)
    }

    /// Appends all the data from `r` until EOF and returns the number of appended bytes.
    ///
    /// The data read before an error stays in the buffer.
    pub fn read_from(&mut self, r: &mut impl Read) -> io::Result<u64> {
        let start = self.b.len();
        let mut offset = start;
        // Pre-allocate at least 4KiB.
        self.b.resize(self.b.capacity().max(4 * 1024).max(start), 0);
        let res = loop {
            let cap = self.b.len();
            if cap - offset < cap / 16 {
                // Grow by 30%: higher rates waste memory when reading big amounts of data.
                let n = cap + cap * 3 / 10;
                self.b.reserve_exact(n - cap);
                self.b.resize(n, 0);
            }
            match r.read(&mut self.b[offset..]) {
                Ok(0) => break Ok((offset - start) as u64),
                Ok(n) => offset += n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => break Err(err),
            }
        };
        self.b.truncate(offset);
        res
    }

    /// Returns a new reader for the buffer.
    pub fn new_reader(&self) -> Reader<'_> {
        Reader { bb: self, read_offset: 0 }
    }
}

impl Write for ByteBuffer {
    fn write(&mut self, p: &[u8]) -> io::Result<usize> {
        self.must_write(p);
        Ok(p.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A reader of a [`ByteBuffer`].
pub struct Reader<'a> {
    bb: &'a ByteBuffer,
    read_offset: usize,
}

impl Reader<'_> {
    /// Returns the path of the underlying buffer.
    pub fn path(&self) -> String {
        self.bb.path()
    }

    pub fn must_close(self) {}
}

impl Read for Reader<'_> {
    fn read(&mut self, p: &mut [u8]) -> io::Result<usize> {
        let n = (&self.bb.b[self.read_offset..]).read(p)?;
        self.read_offset += n;
        Ok(n)
    }
}

/// A pool of [`ByteBuffer`]s.
pub struct ByteBufferPool {
    p: Pool<ByteBuffer>,
}

impl ByteBufferPool {
    pub const fn new() -> Self {
        Self { p: Pool::new(64) }
    }

    pub fn get(&self) -> ByteBuffer {
        self.p.get_or(ByteBuffer::default)
    }

    pub fn put(&self, mut bb: ByteBuffer) {
        bb.reset();
        self.p.put(bb);
    }
}

impl Default for ByteBufferPool {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_buffer() {
        let mut bb = ByteBuffer::default();

        assert_eq!(bb.write(&[]).unwrap(), 0);
        assert_eq!(bb.b.len(), 0);

        let data1 = b"123";
        assert_eq!(bb.write(data1).unwrap(), data1.len());
        assert_eq!(bb.b, data1);

        bb.grow(10);

        let data2 = b"1";
        assert_eq!(bb.write(data2).unwrap(), data2.len());
        assert_eq!(bb.b, b"1231");

        bb.reset();
        assert_eq!(bb.b, b"");
        assert_eq!(bb.new_reader().read_offset, 0);
    }

    #[test]
    fn byte_buffer_read_from() {
        let pool = ByteBufferPool::new();

        // zero_bytes
        let mut bb = pool.get();
        assert_eq!(bb.read_from(&mut &b""[..]).unwrap(), 0);
        assert_eq!(bb.b.len(), 0);
        pool.put(bb);

        // non_zero_bytes
        let mut bb = pool.get();
        let s = b"foobarbaz";
        assert_eq!(bb.read_from(&mut &s[..]).unwrap(), s.len() as u64);
        assert_eq!(bb.b, s);
        pool.put(bb);

        // big_number_of_bytes
        let mut bb = pool.get();
        let b: Vec<u8> = (0..1024 * 1024 + 234).map(|i| i as u8).collect();
        assert_eq!(bb.read_from(&mut &b[..]).unwrap(), b.len() as u64);
        assert!(bb.b == b);
        pool.put(bb);

        // non_empty_bb
        let mut bb = pool.get();
        let prefix = b"prefix";
        bb.b.clear();
        bb.b.extend_from_slice(prefix);
        let s = b"aosdfdsafdjsf";
        assert_eq!(bb.read_from(&mut &s[..]).unwrap(), s.len() as u64);
        assert_eq!(bb.b.len(), prefix.len() + s.len());
        assert_eq!(&bb.b[..prefix.len()], prefix);
        assert_eq!(&bb.b[prefix.len()..], s);
        pool.put(bb);
    }

    #[test]
    fn byte_buffer_read() {
        let mut bb = ByteBuffer::default();
        let bar = "bar";
        write!(bb, "foo, {bar}, baz").unwrap();
        let n = bb.b.len();
        assert_eq!(bb.b, b"foo, bar, baz");

        let mut r = bb.new_reader();
        assert_eq!(r.read_offset, 0);
        let mut r_copy = bb.new_reader();

        let mut bb1 = ByteBuffer::default();
        let n1 = io::copy(&mut r, &mut bb1).unwrap();
        assert_eq!(r.read_offset as u64, n1);
        assert_eq!(n1, n as u64);
        assert_eq!(bb1.b, b"foo, bar, baz");

        // EOF
        let mut buf = vec![0; n];
        assert_eq!(r.read(&mut buf).unwrap(), 0);

        // Read data from r_copy
        assert_eq!(r_copy.read_offset, 0);
        let mut buf = vec![0; n + 13];
        let n2 = r_copy.read(&mut buf).unwrap();
        assert_eq!(n2, n);
        assert_eq!(&buf[..n2], b"foo, bar, baz");
        assert_eq!(r_copy.read_offset, n2);
    }
}
