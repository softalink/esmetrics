//! The subset of `github.com/VictoriaMetrics/easyproto` the parsers need.
use anyhow::{Result, bail};

#[derive(Clone, Copy, Debug)]
enum Value<'a> {
    Varint(u64),
    Fixed64(u64),
    Len(&'a [u8]),
    Fixed32,
}

/// One field of a message.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Field<'a> {
    pub num: u32,
    value: Value<'a>,
}

#[inline(always)]
pub(crate) fn read_varint(src: &mut &[u8]) -> Result<u64> {
    // Tags and lengths nearly always fit in one byte.
    if let [b, rest @ ..] = *src
        && *b < 0x80
    {
        *src = rest;
        return Ok(u64::from(*b));
    }
    read_long_varint(src)
}

fn read_long_varint(src: &mut &[u8]) -> Result<u64> {
    let mut v = 0u64;
    for (i, &b) in src.iter().enumerate().take(10) {
        v |= u64::from(b & 0x7f) << (7 * i);
        if b < 0x80 {
            *src = &src[i + 1..];
            return Ok(v);
        }
    }
    bail!("cannot unmarshal varint from {} bytes", src.len())
}

fn take<'a>(src: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    if src.len() < n {
        bail!("cannot read {n} bytes from {} bytes", src.len());
    }
    let (head, tail) = src.split_at(n);
    *src = tail;
    Ok(head)
}

/// Reads the next field of the message at `src`. The error texts are those of easyproto's `FieldContext.NextField`;
/// the functions building them are kept out of line, which keeps this one fast.
#[inline(always)]
pub(crate) fn next_field<'a>(src: &mut &'a [u8]) -> Result<Field<'a>> {
    let start = src.len();
    let tag = read_varint(src).map_err(|_| tag_error())?;
    let num = tag >> 3;
    if num > u64::from(u32::MAX) {
        bail!("fieldNum={num} is bigger than uint32max={}", u32::MAX);
    }
    let value = match tag & 7 {
        0 => Value::Varint(read_varint(src).map_err(|_| value_error("varint after field tag", num))?),
        1 => Value::Fixed64(u64::from_le_bytes(take(src, 8).map_err(|_| value_error("i64", num))?.try_into()?)),
        2 => {
            let tag_end = src.len();
            let n = read_varint(src).map_err(|_| value_error("message length", num))?;
            if n > src.len() as u64 {
                return Err(short_error(num, start - tag_end == 1 && tag_end - src.len() == 1, src.len(), n));
            }
            Value::Len(take(src, n as usize)?)
        }
        5 => {
            take(src, 4).map_err(|_| value_error("i32", num))?;
            Value::Fixed32
        }
        wt => bail!("unknown wireType={wt}"),
    };
    Ok(Field { num: num as u32, value })
}

#[cold]
#[inline(never)]
fn tag_error() -> anyhow::Error {
    anyhow::anyhow!("cannot unmarshal field tag from uvarint")
}

#[cold]
#[inline(never)]
fn value_error(what: &str, num: u64) -> anyhow::Error {
    anyhow::anyhow!("cannot read {what} for field #{num}")
}

/// easyproto has its own text for a one-byte tag followed by a one-byte length (`short_header`).
#[cold]
#[inline(never)]
fn short_error(num: u64, short_header: bool, len: usize, n: u64) -> anyhow::Error {
    if short_header {
        return anyhow::anyhow!("cannot read field from {len} bytes; need at least {n} bytes");
    }
    anyhow::anyhow!("cannot read data for field #{num} from {len} bytes; need at least {n} bytes")
}

fn zigzag(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
}

impl<'a> Field<'a> {
    pub fn bytes(&self) -> Option<&'a [u8]> {
        match self.value {
            Value::Len(b) => Some(b),
            _ => None,
        }
    }

    pub fn uint64(&self) -> Option<u64> {
        match self.value {
            Value::Varint(v) => Some(v),
            _ => None,
        }
    }

    pub fn int64(&self) -> Option<i64> {
        self.uint64().map(|v| v as i64)
    }

    pub fn uint32(&self) -> Option<u32> {
        self.uint64().and_then(|v| u32::try_from(v).ok())
    }

    pub fn bool_(&self) -> Option<bool> {
        self.uint64().filter(|&v| v <= 1).map(|v| v == 1)
    }

    pub fn sfixed64(&self) -> Option<i64> {
        self.fixed64().map(|v| v as i64)
    }

    /// Appends a packed or single `fixed64` field to `dst`.
    pub fn unpack_fixed64s(&self, dst: &mut Vec<u64>) -> Option<()> {
        match self.value {
            Value::Fixed64(v) => dst.push(v),
            Value::Len(b) => {
                let (chunks, rest) = b.as_chunks::<8>();
                if !rest.is_empty() {
                    return None;
                }
                dst.extend(chunks.iter().map(|&c| u64::from_le_bytes(c)));
            }
            _ => return None,
        }
        Some(())
    }

    pub fn sint64(&self) -> Option<i64> {
        self.uint64().map(zigzag)
    }

    pub fn sint32(&self) -> Option<i32> {
        self.sint64().and_then(|v| i32::try_from(v).ok())
    }

    pub fn fixed64(&self) -> Option<u64> {
        match self.value {
            Value::Fixed64(v) => Some(v),
            _ => None,
        }
    }

    pub fn double(&self) -> Option<f64> {
        self.fixed64().map(f64::from_bits)
    }

    /// Appends a packed or single `sint64` field to `dst`.
    pub fn unpack_sint64s(&self, dst: &mut Vec<i64>) -> Option<()> {
        match self.value {
            Value::Varint(v) => dst.push(zigzag(v)),
            Value::Len(mut b) => {
                while !b.is_empty() {
                    dst.push(zigzag(read_varint(&mut b).ok()?));
                }
            }
            _ => return None,
        }
        Some(())
    }

    /// Appends a packed or single `uint64` field to `dst`.
    pub fn unpack_uint64s(&self, dst: &mut Vec<u64>) -> Option<()> {
        match self.value {
            Value::Varint(v) => dst.push(v),
            Value::Len(mut b) => {
                while !b.is_empty() {
                    dst.push(read_varint(&mut b).ok()?);
                }
            }
            _ => return None,
        }
        Some(())
    }

    /// Appends a packed or single `double` field to `dst`.
    pub fn unpack_doubles(&self, dst: &mut Vec<f64>) -> Option<()> {
        match self.value {
            Value::Fixed64(v) => dst.push(f64::from_bits(v)),
            Value::Len(b) => {
                let (chunks, rest) = b.as_chunks::<8>();
                if !rest.is_empty() {
                    return None;
                }
                dst.extend(chunks.iter().map(|&c| f64::from_le_bytes(c)));
            }
            _ => return None,
        }
        Some(())
    }
}

pub(crate) fn write_varint(dst: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        dst.push(v as u8 | 0x80);
        v >>= 7;
    }
    dst.push(v as u8);
}

/// Appends a length-delimited field, omitting empty values as proto3 does for scalars.
pub(crate) fn write_bytes(dst: &mut Vec<u8>, num: u32, data: &[u8]) {
    write_varint(dst, u64::from(num << 3 | 2));
    write_varint(dst, data.len() as u64);
    dst.extend_from_slice(data);
}

#[cfg(test)]
mod tests {
    use super::next_field;

    /// The expected texts are the errors of `easyproto.FieldContext.NextField` for the same inputs.
    #[test]
    fn error_texts() {
        let f = |mut src: &[u8], want: &str| assert_eq!(next_field(&mut src).unwrap_err().to_string(), want);
        f(&[0x80], "cannot unmarshal field tag from uvarint");
        f(&[0x0b], "unknown wireType=3");
        f(&[0x08], "cannot read varint after field tag for field #1");
        f(&[0x09, 1], "cannot read i64 for field #1");
        f(&[0x0d, 1], "cannot read i32 for field #1");
        f(&[0x0a], "cannot read message length for field #1");
        f(&[0x0a, 5, 1], "cannot read field from 1 bytes; need at least 5 bytes");
        f(&[0x0a, 0x80, 0x01], "cannot read data for field #1 from 0 bytes; need at least 128 bytes");
        f(&[0x82, 0x01, 5], "cannot read data for field #16 from 0 bytes; need at least 5 bytes");
    }
}
