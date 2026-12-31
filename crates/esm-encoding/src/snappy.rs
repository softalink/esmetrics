//! `lib/encoding/snappy`: the Snappy block format.
use anyhow::{Context, Result, anyhow, bail};

/// The text of `snappy.ErrCorrupt` of Go, which is its error for every malformed block.
const CORRUPT_INPUT: &str = "snappy: corrupt input";

/// Decodes the snappy block `src` into `dst`, replacing its contents.
///
/// Returns an error if the decoded size exceeds `max_data_size_bytes`; zero means there is no limit.
pub fn decode(dst: &mut Vec<u8>, src: &[u8], max_data_size_bytes: usize) -> Result<()> {
    dst.clear();
    if src.is_empty() {
        // `snap` treats empty input as an empty block, while Go reports corrupted input.
        bail!("cannot read snappy header: {CORRUPT_INPUT}");
    }
    let len = snap::raw::decompress_len(src).map_err(|_| anyhow!("cannot read snappy header: {CORRUPT_INPUT}"))?;
    if max_data_size_bytes > 0 && len > max_data_size_bytes {
        bail!("too big data size {len} exceeding {max_data_size_bytes} bytes");
    }
    // The size comes from untrusted input, so do not abort when it cannot be allocated.
    dst.try_reserve(len).context("cannot allocate buffer for snappy data")?;
    dst.resize(len, 0);
    match snap::raw::Decoder::new().decompress(src, dst) {
        Ok(n) => {
            dst.truncate(n);
            Ok(())
        }
        Err(_) => {
            dst.clear();
            Err(anyhow!(CORRUPT_INPUT))
        }
    }
}

/// Encodes `src` as a snappy block into `dst`, replacing its contents.
pub fn encode(dst: &mut Vec<u8>, src: &[u8]) {
    dst.clear();
    dst.resize(snap::raw::max_compress_len(src.len()), 0);
    match snap::raw::Encoder::new().compress(src, dst) {
        Ok(n) => dst.truncate(n),
        Err(err) => esm_runtime::panicf!("BUG: cannot compress {} bytes with snappy: {err}", src.len()),
    }
}

#[cfg(test)]
mod tests {
    use crate::go_rand::unhex;

    #[test]
    fn decode_ok() {
        let data = vec![0u8; 32 * 1024];
        let mut encoded = vec![];
        super::encode(&mut encoded, &data);
        // regular block without limit; regular block which fits the limit
        for limit in [0, 68 * 1024] {
            let mut got = vec![];
            super::decode(&mut got, &encoded, limit).unwrap();
            assert_eq!(got, data);
        }
    }

    #[test]
    fn decode_fail() {
        fn f(src: &[u8], limit: usize) {
            assert!(super::decode(&mut vec![], src, limit).is_err());
        }
        // malformed block
        let malformed =
            unhex("97eab4890a170a085f5f6e616d655f5f120b746573745f6d6574726963121009000000000000f03f10d48fc9b2a333");
        f(&malformed, 32 * 1024 * 1024);
        // valid block exceeds the limit
        let mut encoded = vec![];
        super::encode(&mut encoded, &vec![0u8; 32 * 1024]);
        f(&encoded, 1024);
        // invalid block
        f(&[], 0);
    }
}
