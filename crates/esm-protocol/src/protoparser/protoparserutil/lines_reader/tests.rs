use std::io::{self, Read};

use super::*;

type ReadResult = (Vec<u8>, Vec<u8>, Result<(), ReadLinesError>);

fn read_block(r: &mut dyn Read, mut dst: Vec<u8>, mut tail: Vec<u8>) -> ReadResult {
    let res = read_lines_block(r, &mut dst, &mut tail);
    (dst, tail, res)
}

struct FailureReader;

impl Read for FailureReader {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other("some error"))
    }
}

struct UnexpectedEofReader;

impl Read for UnexpectedEofReader {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::ErrorKind::UnexpectedEof.into())
    }
}

struct EofReader;

impl Read for EofReader {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Ok(0)
    }
}

struct SingleByteReader<'a>(&'a [u8]);

impl Read for SingleByteReader<'_> {
    fn read(&mut self, p: &mut [u8]) -> io::Result<usize> {
        let Some((&c, rest)) = self.0.split_first() else {
            return Ok(0);
        };
        p[0] = c;
        self.0 = rest;
        Ok(1)
    }
}

#[test]
fn read_lines_block_failure() {
    let f = |s: &[u8]| {
        assert!(read_block(&mut &s[..], vec![], vec![]).2.is_err());
        assert!(read_block(&mut SingleByteReader(s), vec![], vec![]).2.is_err());
        assert!(read_block(&mut FailureReader, vec![], vec![]).2.is_err());
        let res = read_block(&mut UnexpectedEofReader, vec![], vec![]).2;
        assert!(matches!(res, Ok(()) | Err(ReadLinesError::Eof)));
        let res = read_block(&mut EofReader, vec![], vec![]).2;
        assert!(matches!(res, Ok(()) | Err(ReadLinesError::Eof)));
    };
    // empty string
    f(b"");
    // too long string
    f(&vec![0; MAX_LINE_SIZE + 1]);
}

fn read_all(r: &mut dyn Read) -> Vec<String> {
    let (mut dst, mut tail, mut lines) = (vec![], vec![], vec![]);
    loop {
        match read_lines_block(r, &mut dst, &mut tail) {
            Ok(()) => lines.push(String::from_utf8(dst.clone()).unwrap()),
            Err(ReadLinesError::Eof) => return lines,
            Err(e) => panic!("unexpected error: {e}"),
        }
    }
}

#[test]
fn read_lines_block_multi_lines_single_byte_reader() {
    let f = |s: &str, want: &[&str]| assert_eq!(read_all(&mut SingleByteReader(s.as_bytes())), want, "{s:?}");
    f("", &[]);
    f("foo", &["foo"]);
    f("foo\n", &["foo"]);
    f("foo\nbar", &["foo", "bar"]);
    f("\nfoo\nbar", &["", "foo", "bar"]);
    f("\nfoo\nbar\n", &["", "foo", "bar"]);
    f("\nfoo\nbar\n\n", &["", "foo", "bar", ""]);
}

#[test]
fn read_lines_block_multi_lines_bytes_buffer() {
    let f = |s: &str, want: &[&str]| assert_eq!(read_all(&mut s.as_bytes()), want, "{s:?}");
    f("", &[]);
    f("foo", &["foo"]);
    f("foo\n", &["foo"]);
    f("foo\nbar", &["foo", "bar"]);
    f("\nfoo\nbar", &["\nfoo", "bar"]);
    f("\nfoo\nbar\n", &["\nfoo\nbar"]);
    f("\nfoo\nbar\n\n", &["\nfoo\nbar\n"]);
}

#[test]
fn read_lines_block_success_single_byte_reader() {
    let f = |s: &[u8], want_dst: &[u8], want_tail: &[u8]| {
        let (dst, mut tail, res) = read_block(&mut SingleByteReader(s), vec![], vec![]);
        assert!(res.is_ok());
        assert_eq!((&dst[..], &tail[..]), (want_dst, want_tail));
        // Verify the same with non-empty dst and tail buffers.
        tail.clear();
        let (dst, tail, res) = read_block(&mut SingleByteReader(s), dst, tail);
        assert!(res.is_ok());
        assert_eq!((&dst[..], &tail[..]), (want_dst, want_tail), "non-empty bufs");
    };
    f(b"\n", b"", b"");
    f(b"foo\n", b"foo", b"");
    f(b"\nfoo", b"", b"");
    f(b"foo\nbar", b"foo", b"");
    f(b"foo\nbar\nbaz", b"foo", b"");
    f(b"foo", b"foo", b"");
    // The maximum line size
    let mut b = vec![0; MAX_LINE_SIZE + 10];
    b[MAX_LINE_SIZE] = b'\n';
    f(&b, &b[..MAX_LINE_SIZE], b"");
}

#[test]
fn read_lines_block_success_bytes_buffer() {
    let f = |s: &[u8], want_dst: &[u8], want_tail: &[u8]| {
        let (dst, mut tail, res) = read_block(&mut &s[..], vec![], vec![]);
        assert!(res.is_ok());
        assert_eq!((&dst[..], &tail[..]), (want_dst, want_tail));
        // Verify the same with non-empty dst and tail buffers.
        tail.clear();
        let (dst, tail, res) = read_block(&mut &s[..], dst, tail);
        assert!(res.is_ok());
        assert_eq!((&dst[..], &tail[..]), (want_dst, want_tail), "non-empty bufs");
    };
    f(b"\n", b"", b"");
    f(b"foo\n", b"foo", b"");
    f(b"\nfoo", b"", b"foo");
    f(b"foo\nbar", b"foo", b"bar");
    f(b"foo\nbar\nbaz", b"foo\nbar", b"baz");
    // The maximum line size
    let mut b = vec![0; MAX_LINE_SIZE + 10];
    b[MAX_LINE_SIZE] = b'\n';
    f(&b, &b[..MAX_LINE_SIZE], &b[MAX_LINE_SIZE + 1..]);
}
