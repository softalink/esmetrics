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
        // Pre-allocate at least 4KiB.
        self.b.reserve_exact((4 * 1024_usize).saturating_sub(start));
        loop {
            let (len, cap) = (self.b.len(), self.b.capacity());
            if cap - len < cap / 16 {
                // Grow by 30%: higher rates waste memory when reading big amounts of data.
                self.b.reserve_exact(cap + cap * 3 / 10 - len);
            }
            // Read into the spare capacity only. `read_to_end` doesn't zero the part which isn't
            // filled, retries interrupted reads and keeps the data read before an error.
            let spare = self.b.capacity() - len;
            if r.by_ref().take(spare as u64).read_to_end(&mut self.b)? < spare {
                return Ok((self.b.len() - start) as u64);
            }
        }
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

    /// A small read into a big reused buffer must cost as much as the data, not as the capacity.
    #[test]
    fn read_from_leaves_the_unused_capacity_alone() {
        let mut bb = ByteBuffer { b: vec![0xAA; 1 << 20] };
        bb.reset();
        let cap = bb.b.capacity();
        assert_eq!(bb.read_from(&mut &[1u8; 1000][..]).unwrap(), 1000);
        assert_eq!(bb.b, [1u8; 1000]);
        assert_eq!(bb.b.capacity(), cap);
        let last = bb.b.spare_capacity_mut().last().unwrap();
        // SAFETY: the whole allocation was initialized by `vec!` above and it wasn't reallocated,
        // as the capacity check shows.
        assert_eq!(unsafe { last.assume_init() }, 0xAA);
    }

    /// Returns its data in pieces, then fails. One call is interrupted.
    struct Failing(usize, bool);

    impl Read for Failing {
        fn read(&mut self, p: &mut [u8]) -> io::Result<usize> {
            if !std::mem::replace(&mut self.1, true) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if self.0 == 0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            let n = self.0.min(p.len()).min(777);
            p[..n].fill(7);
            self.0 -= n;
            Ok(n)
        }
    }

    #[test]
    fn read_from_keeps_the_data_read_before_an_error() {
        let mut bb = ByteBuffer::default();
        let err = bb.read_from(&mut Failing(100_000, false)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(bb.b, vec![7; 100_000]);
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
