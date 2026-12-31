use std::io::{self, Read};

use anyhow::{Context, Result, bail};
use esm_encoding::{snappy, zstd};
use esm_runtime::flagutil::Bytes;

use super::{Recycle, VecPool};
use crate::writeconcurrencylimiter::Token;

/// Snappy's own limit is 2 GB, which is too high for insert requests.
const MAX_SNAPPY_BLOCK_SIZE: usize = 56_000_000;

/// A buffer for a whole request body.
#[derive(Default)]
pub(super) struct Body(pub(super) Vec<u8>);

impl Recycle for Body {
    fn recycle(&mut self) -> bool {
        // Don't keep a buffer much bigger than what was last needed.
        let keep = self.0.capacity() <= 1024 * 1024 || self.0.capacity() <= 4 * self.0.len();
        self.0.clear();
        keep && self.0.capacity() <= 16 * 1024 * 1024
    }
}

static BODIES: VecPool<Body> = VecPool::new();

/// Reads the whole data from `r`, decompresses it according to `encoding` and passes it to `callback`.
/// `max_data_size` limits both the data read from `r` and the decompressed data.
/// `flag_name` names the flag holding the limit in error messages.
pub fn read_uncompressed_data(
    mut r: impl Read,
    encoding: &str,
    max_data_size: &Bytes,
    flag_name: &str,
    callback: impl FnOnce(&[u8]) -> Result<()>,
) -> Result<()> {
    // Wait for the first byte before obtaining the concurrency token and allocating buffers,
    // so connections without incoming data cost nothing. Errors resurface in the next read.
    let mut first = [0u8; 1];
    let first_len = loop {
        match r.read(&mut first) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            other => break other?,
        }
    };
    let r = first[..first_len].chain(r);
    let _token = Token::obtain()?;

    match encoding {
        "zstd" | "snappy" => {
            // These are read in full and decompressed by a single call.
            read_full(r, max_data_size, flag_name, |data| {
                let mut dbb = BODIES.get();
                let limit = usize::try_from(max_data_size.n).unwrap_or(0);
                if encoding == "zstd" {
                    zstd::decompress_limited(&mut dbb.0, data, limit).context("cannot decompress data")?;
                } else {
                    snappy::decode(&mut dbb.0, data, limit).context("cannot decompress data")?;
                }
                if dbb.0.len() as i64 > max_data_size.n {
                    bail!("too big decompressed data size exceeding -{flag_name}={} bytes", max_data_size.n);
                }
                let res = callback(&dbb.0);
                BODIES.put(dbb);
                res
            })
        }
        _ => read_full(get_uncompressed_reader(r, encoding)?, max_data_size, flag_name, callback),
    }
}

fn read_full(
    r: impl Read,
    max_data_size: &Bytes,
    flag_name: &str,
    callback: impl FnOnce(&[u8]) -> Result<()>,
) -> Result<()> {
    let limit = max_data_size.n.max(0) as u64;
    let mut bb = BODIES.get();
    r.take(limit + 1).read_to_end(&mut bb.0)?;
    if bb.0.len() as i64 > max_data_size.n {
        bail!("too big data size exceeding -{flag_name}={} bytes", max_data_size.n);
    }
    let res = callback(&bb.0);
    BODIES.put(bb);
    res
}

/// Returns a reader of the data compressed according to `encoding`.
pub fn get_uncompressed_reader<'a>(mut r: impl Read + 'a, encoding: &str) -> Result<Box<dyn Read + 'a>> {
    Ok(match encoding {
        "zstd" => Box::new(zstd::Reader::new(r)),
        "snappy" => {
            // Snappy data is compressed in block mode, so it must be read in full.
            let mut compressed = Vec::new();
            (&mut r)
                .take(MAX_SNAPPY_BLOCK_SIZE as u64 + 1)
                .read_to_end(&mut compressed)
                .context("cannot read snappy-encoded data block")?;
            if compressed.len() > MAX_SNAPPY_BLOCK_SIZE {
                bail!("cannot read snappy-encoded data block because its' size exceeds {MAX_SNAPPY_BLOCK_SIZE} bytes");
            }
            let mut data = Vec::new();
            snappy::decode(&mut data, &compressed, MAX_SNAPPY_BLOCK_SIZE)
                .context("cannot decode snappy-encoded data block")?;
            Box::new(io::Cursor::new(data))
        }
        "gzip" => Box::new(flate2::read::MultiGzDecoder::new(with_header(r, gzip_header)?)),
        "deflate" => Box::new(flate2::read::ZlibDecoder::new(with_header(r, zlib_header)?)),
        // Datadog extensions send `Content-Encoding: identity`, which RFC 2616 doesn't support.
        "" | "none" | "identity" => Box::new(r),
        _ => bail!("unsupported contentType: {encoding}"),
    })
}

/// The fixed part of a gzip header.
fn gzip_header(h: &[u8; 10]) -> Result<()> {
    if h[..3] != [0x1f, 0x8b, 8] {
        bail!("gzip: invalid header");
    }
    Ok(())
}

fn zlib_header(h: &[u8; 2]) -> Result<()> {
    if h[0] & 0x0f != 8 || h[0] >> 4 > 7 || u16::from_be_bytes(*h) % 31 != 0 {
        bail!("zlib: invalid header");
    }
    Ok(())
}

/// Reads and checks the header of `r` at once, as Go does when it creates a gzip or zlib
/// reader; flate2 only does so on the first read, which a parser may never report. The
/// returned reader starts at the header again.
fn with_header<R: Read, const N: usize>(
    mut r: R,
    check: fn(&[u8; N]) -> Result<()>,
) -> Result<io::Chain<io::Cursor<[u8; N]>, R>> {
    let mut header = [0; N];
    let mut len = 0;
    while len < N {
        match r.read(&mut header[len..]) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    match len {
        // Go's `gzip.NewReader` passes a plain `EOF` on; `zlib.NewReader` doesn't.
        0 if N > 2 => bail!("EOF"),
        len if len < N => bail!("unexpected EOF"),
        _ => {}
    }
    check(&header)?;
    Ok(io::Cursor::new(header).chain(r))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn test_data() -> Vec<u8> {
        (0..64 * 1024).map(|i| i as u8).collect()
    }

    #[test]
    fn read_uncompressed_data_success() {
        for encoding in ["zstd", "snappy", "gzip", "deflate", "", "none"] {
            let data = test_data();
            let encoded = match encoding {
                "zstd" => {
                    let mut dst = Vec::new();
                    zstd::compress_level(&mut dst, &data, 1);
                    dst
                }
                "snappy" => {
                    let mut dst = Vec::new();
                    snappy::encode(&mut dst, &data);
                    dst
                }
                "gzip" => {
                    let mut w = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
                    w.write_all(&data).unwrap();
                    w.finish().unwrap()
                }
                "deflate" => {
                    let mut w = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                    w.write_all(&data).unwrap();
                    w.finish().unwrap()
                }
                _ => data.clone(),
            };
            let limit = Bytes::new(data.len() as i64);
            let res = read_uncompressed_data(&encoded[..], encoding, &limit, "fake-flag", |result| {
                assert_eq!(result, data, "encoding={encoding:?}");
                Ok(())
            });
            assert!(res.is_ok(), "unexpected error for encoding={encoding:?}: {res:?}");
        }
    }

    /// Go's gzip and zlib readers read the header when they are created, so a stream parser
    /// rejects a body without one.
    #[test]
    fn readers_need_the_whole_header() {
        for (encoding, body, want) in [
            ("gzip", &b""[..], "EOF"),
            ("gzip", b"abc", "unexpected EOF"),
            ("gzip", b"\x1f\x8b\x08\x00", "unexpected EOF"),
            ("gzip", b"abcdefghijkl", "gzip: invalid header"),
            ("deflate", b"", "unexpected EOF"),
            ("deflate", b"x", "unexpected EOF"),
            ("deflate", b"abc", "zlib: invalid header"),
        ] {
            let got = get_uncompressed_reader(body, encoding).map(|_| ()).map_err(|e| format!("{e:#}"));
            assert_eq!(got, Err(want.to_owned()), "{encoding} {body:?}");
        }
    }

    #[test]
    fn read_uncompressed_data_invalid_encoding() {
        let res = read_uncompressed_data(
            &b"foo bar baz"[..],
            "unsupported-encoding",
            &Bytes::new(10000),
            "fake-flag",
            |result| panic!("unexpected data read: {result:?}"),
        );
        assert!(res.is_err(), "expecting non-nil error for unsupported encoding");
    }

    #[test]
    fn read_uncompressed_data_too_big_size() {
        let data = test_data();
        let mut encoded = Vec::new();
        snappy::encode(&mut encoded, &data);
        let limit = Bytes::new(data.len() as i64 - 1);
        let res = read_uncompressed_data(&encoded[..], "snappy", &limit, "fake-flag", |result| {
            panic!("unexpected data read: {result:?}")
        });
        assert!(res.is_err(), "expecting non-nil error for too long data");
    }
}
