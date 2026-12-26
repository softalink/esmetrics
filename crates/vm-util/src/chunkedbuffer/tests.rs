use std::io::{self, Read, Write};

use super::*;

#[test]
fn buffer() {
    let mut cb = get();

    for _ in 0..10 {
        cb.reset();

        // Write data to chunked buffer
        let mut total_size = 0;
        for j in 1..1000usize {
            let b: Vec<u8> = (0..j).map(|k| k as u8).collect();
            cb.must_write(&b);
            total_size += b.len();
        }
        assert_eq!(cb.len(), total_size);
        assert!(cb.size_bytes() >= total_size);

        // Read the data via must_read_at.
        let mut off = 0;
        for j in 1..1000usize {
            let mut b = vec![0; j];
            cb.must_read_at(&mut b, off as u64);
            off += j;
            assert!(b.iter().enumerate().all(|(k, &c)| c == k as u8), "unexpected data at j={j}");
        }

        // Read the data via new_reader.
        let mut r = cb.new_reader();
        let mut data = Vec::new();
        let n = r.read_to_end(&mut data).unwrap();
        assert_eq!(n, off);
        // The reader path is equivalent to the buffer path.
        assert_eq!(r.path(), cb.path());
        r.must_close();

        let mut off = 0;
        for j in 1..1000usize {
            let b = &data[off..off + j];
            off += j;
            assert!(b.iter().enumerate().all(|(k, &c)| c == k as u8), "unexpected data at j={j}");
        }

        // Copy the data to another chunked buffer via write_to.
        let mut cb2 = get();
        let (n, res) = cb.write_to(&mut cb2);
        res.unwrap();
        assert_eq!(n, off as u64);

        let mut data2 = Vec::new();
        assert_eq!(cb2.new_reader().read_to_end(&mut data2).unwrap(), off);
        assert!(data == data2, "unexpected data at the second chunked buffer");

        cb2.must_close();
        put(cb2);
    }
    put(cb);
}

#[test]
fn buffer_read_from() {
    let mut cb = get();

    assert_eq!(cb.read_from(&mut &b"foo"[..]).unwrap(), 3);
    assert_eq!(cb.read_from(&mut &b"bar"[..]).unwrap(), 3);

    let mut result = Vec::new();
    cb.must_write_to(&mut result);
    assert_eq!(result, b"foobar");
    put(cb);
}

#[test]
fn buffer_must_read_at_zero_data() {
    let cb = Buffer::default();
    cb.must_read_at(&mut [], 0);
}

#[test]
fn buffer_reader_zero_data() {
    let cb = Buffer::default();
    let mut data = Vec::new();
    cb.new_reader().read_to_end(&mut data).unwrap();
    assert_eq!(data.len(), 0);
}

#[test]
fn buffer_reader_single_chunk() {
    let mut cb = Buffer::default();
    write!(cb, "foo bar baz").unwrap();
    let mut r = cb.new_reader();
    let mut b = [0; 4];

    r.read_exact(&mut b).unwrap();
    assert_eq!(&b, b"foo ");
    r.read_exact(&mut b).unwrap();
    assert_eq!(&b, b"bar ");

    let mut data = Vec::new();
    r.read_to_end(&mut data).unwrap();
    assert_eq!(data, b"baz");
}

#[test]
fn buffer_write_to_zero_data() {
    let cb = Buffer::default();
    let mut bb = Vec::new();
    cb.must_write_to(&mut bb);
    assert_eq!(bb.len(), 0);
}

#[derive(Default)]
struct FaultyWriter {
    bytes_to_accept: usize,
    return_invalid_bytes_read: bool,
    bytes_read: usize,
}

impl Write for FaultyWriter {
    fn write(&mut self, p: &[u8]) -> io::Result<usize> {
        if self.return_invalid_bytes_read {
            return Ok(0);
        }
        if self.bytes_read + p.len() > self.bytes_to_accept {
            let n = self.bytes_to_accept - self.bytes_read;
            self.bytes_read = self.bytes_to_accept;
            return if n > 0 { Ok(n) } else { Err(io::Error::other("some error")) };
        }
        self.bytes_read += p.len();
        Ok(p.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn buffer_write_to_broken_writer() {
    let mut cb = Buffer::default();
    write!(cb, "foo bar baz").unwrap();

    let (n, res) = cb.write_to(&mut FaultyWriter::default());
    assert!(res.is_err());
    assert_eq!(n, 0);

    let (n, res) = cb.write_to(&mut FaultyWriter { bytes_to_accept: 5, ..Default::default() });
    assert!(res.is_err());
    assert_eq!(n, 5);

    let (n, res) = cb.write_to(&mut FaultyWriter { return_invalid_bytes_read: true, ..Default::default() });
    assert!(res.is_err());
    assert_eq!(n, 0);
}
