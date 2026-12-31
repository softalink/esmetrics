//! The few parts of DER which public keys and signatures need.
use anyhow::{Result, anyhow, bail};

pub(super) const INTEGER: u8 = 0x02;
pub(super) const BIT_STRING: u8 = 0x03;
pub(super) const OID: u8 = 0x06;
pub(super) const SEQUENCE: u8 = 0x30;

/// Splits the value with the given `tag` from the start of `input`, returning its content.
pub(super) fn read<'a>(input: &mut &'a [u8], tag: u8) -> Result<&'a [u8]> {
    let truncated = || anyhow!("asn1: syntax error: data truncated");
    let (&[got, first], mut rest) = input.split_first_chunk::<2>().ok_or_else(truncated)?;
    if got != tag {
        bail!("asn1: structure error: tags don't match (0x{tag:02x} vs 0x{got:02x})");
    }
    let mut len = usize::from(first);
    if first & 0x80 != 0 {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 {
            bail!("asn1: structure error: unsupported length");
        }
        let (bytes, tail) = rest.split_at_checked(count).ok_or_else(truncated)?;
        len = bytes.iter().fold(0, |n, &b| n << 8 | usize::from(b));
        if bytes[0] == 0 || len < 0x80 {
            bail!("asn1: structure error: non-minimal length");
        }
        rest = tail;
    }
    let (content, tail) = rest.split_at_checked(len).ok_or_else(truncated)?;
    *input = tail;
    Ok(content)
}

/// The big-endian bytes of a non-negative `INTEGER`, without leading zeros.
pub(super) fn read_unsigned<'a>(input: &mut &'a [u8]) -> Result<&'a [u8]> {
    match read(input, INTEGER)? {
        [] => bail!("asn1: structure error: empty integer"),
        [first, ..] if first & 0x80 != 0 => bail!("asn1: structure error: negative integer"),
        [0, second, ..] if second & 0x80 == 0 => bail!("asn1: structure error: integer not minimally-encoded"),
        bytes => Ok(trim_zeros(bytes)),
    }
}

pub(super) fn trim_zeros(bytes: &[u8]) -> &[u8] {
    &bytes[bytes.iter().take_while(|&&b| b == 0).count()..]
}

fn encode(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    match content.len() {
        n @ 0..0x80 => out.push(n as u8),
        n => {
            let bytes = n.to_be_bytes();
            let bytes = trim_zeros(&bytes);
            out.push(0x80 | bytes.len() as u8);
            out.extend_from_slice(bytes);
        }
    }
    out.extend_from_slice(content);
    out
}

pub(super) fn sequence(content: &[u8]) -> Vec<u8> {
    encode(SEQUENCE, content)
}

/// Encodes a big-endian number.
pub(super) fn unsigned_integer(bytes: &[u8]) -> Vec<u8> {
    let bytes = trim_zeros(bytes);
    // A set high bit would make it negative.
    if bytes.first().is_none_or(|b| b & 0x80 != 0) {
        return encode(INTEGER, &[&[0], bytes].concat());
    }
    encode(INTEGER, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers() {
        for (number, der) in
            [(&[][..], &[2, 1, 0][..]), (&[0, 0], &[2, 1, 0]), (&[0, 127], &[2, 1, 127]), (&[128], &[2, 2, 0, 128])]
        {
            assert_eq!(unsigned_integer(number), der);
            assert_eq!(read_unsigned(&mut &*der).unwrap(), trim_zeros(number));
        }
        assert_eq!(sequence(&[7; 200])[..3], [0x30, 0x81, 200]);
        assert_eq!(read(&mut &sequence(&[7; 200])[..], SEQUENCE).unwrap(), [7; 200]);
        for bad in
            [&[][..], &[2], &[2, 0], &[2, 1], &[2, 1, 200], &[2, 2, 0, 1], &[2, 0x80], &[2, 0x81, 1, 1], &[3, 1, 0]]
        {
            assert!(read_unsigned(&mut &*bad).is_err(), "{bad:?}");
        }
    }
}
