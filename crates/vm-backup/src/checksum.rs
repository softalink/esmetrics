//! Checksums of objects.
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};

/// The algorithms known to the AWS SDK, in its order.
pub(crate) const NAMES: &[&str] =
    &["CRC32", "CRC32C", "SHA1", "SHA256", "CRC64NVME", "SHA512", "MD5", "XXHASH64", "XXHASH3", "XXHASH128"];

type Tables = [[u64; 256]; 8];

/// The slicing-by-8 tables of the reflected polynomial `poly`.
const fn crc_tables(poly: u64) -> Tables {
    let mut tables = [[0; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u64;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ poly } else { crc >> 1 };
            bit += 1;
        }
        tables[0][i] = crc;
        i += 1;
    }
    let mut t = 1;
    while t < 8 {
        let mut i = 0;
        while i < 256 {
            let prev: u64 = tables[t - 1][i];
            tables[t][i] = (prev >> 8) ^ tables[0][(prev & 0xFF) as usize];
            i += 1;
        }
        t += 1;
    }
    tables
}

static CRC32: Tables = crc_tables(0xEDB8_8320);
static CRC32C: Tables = crc_tables(0x82F6_3B78);
static CRC64NVME: Tables = crc_tables(0x9A6C_9329_AC4B_C9B5);

/// Continues `crc` with `data`. The bits are inverted at the start and at the end.
fn update(tables: &Tables, mut crc: u64, data: &[u8]) -> u64 {
    let (chunks, rest) = data.as_chunks::<8>();
    for chunk in chunks {
        let v = (crc ^ u64::from_le_bytes(*chunk)).to_le_bytes();
        crc = (0..8).fold(0, |acc, i| acc ^ tables[7 - i][usize::from(v[i])]);
    }
    for &b in rest {
        crc = (crc >> 8) ^ tables[0][usize::from(crc as u8 ^ b)];
    }
    crc
}

/// `init` has all the bits of the checksum set.
fn crc(tables: &Tables, init: u64, data: &[u8]) -> u64 {
    update(tables, init, data) ^ init
}

/// The CRC32C of `data`, i.e. the one with the polynomial of Castagnoli.
pub fn crc32c(data: &[u8]) -> u32 {
    crc(&CRC32C, u64::from(u32::MAX), data) as u32
}

/// A CRC32C of data which arrives in pieces.
#[derive(Default)]
pub(crate) struct Crc32c(u32);

impl Crc32c {
    pub fn update(&mut self, data: &[u8]) {
        self.0 = !(update(&CRC32C, u64::from(!self.0), data) as u32);
    }

    pub fn base64(&self) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(self.0.to_be_bytes())
    }
}

/// The checksum of `data` in base64; `None` for an algorithm which the AWS SDK for Go can't calculate either.
pub(crate) fn checksum(algorithm: &str, data: &[u8]) -> Option<String> {
    use base64::Engine;
    let crc32 = |tables| (crc(tables, u64::from(u32::MAX), data) as u32).to_be_bytes().to_vec();
    let sum = match algorithm {
        "CRC32" => crc32(&CRC32),
        "CRC32C" => crc32(&CRC32C),
        "CRC64NVME" => crc(&CRC64NVME, u64::MAX, data).to_be_bytes().to_vec(),
        "SHA1" => Sha1::digest(data).to_vec(),
        "SHA256" => Sha256::digest(data).to_vec(),
        "SHA512" => Sha512::digest(data).to_vec(),
        _ => return None,
    };
    Some(base64::engine::general_purpose::STANDARD.encode(sum))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_of_check_strings() {
        use base64::Engine;
        let hex = |algorithm: &str, data: &[u8]| {
            let sum = base64::engine::general_purpose::STANDARD.decode(checksum(algorithm, data).unwrap()).unwrap();
            sum.iter().map(|b| format!("{b:02x}")).collect::<String>()
        };
        // The check values of the algorithms.
        assert_eq!(hex("CRC32", b"123456789"), "cbf43926");
        assert_eq!(hex("CRC32C", b"123456789"), "e3069283");
        assert_eq!(hex("CRC64NVME", b"123456789"), "ae8b14860a799888");
        assert_eq!(hex("SHA1", b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert!(hex("SHA256", b"abc").starts_with("ba7816bf8f01cfea"));
        assert!(hex("SHA512", b"abc").starts_with("ddaf35a193617aba"));
        assert_eq!(checksum("CRC32", b"").unwrap(), "AAAAAA==");
        assert_eq!(checksum("MD5", b""), None);

        let mut crc = Crc32c::default();
        [&b"1234"[..], b"", b"56789"].iter().for_each(|data| crc.update(data));
        assert_eq!(Some(crc.base64()), checksum("CRC32C", b"123456789"));
    }
}
