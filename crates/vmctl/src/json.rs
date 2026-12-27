//! Decoding JSON like Go's `encoding/json`: `null` leaves the default value.
use std::io::Read;

use anyhow::{Result, anyhow};
use serde::{Deserialize, Deserializer};

/// For `#[serde(deserialize_with)]`.
pub fn null_to_default<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

/// `json.NewDecoder(r).Decode`: decodes the first value and ignores the rest.
pub fn decode_first<T: Default + for<'de> Deserialize<'de>>(r: impl Read) -> Result<T> {
    let mut d = serde_json::Deserializer::from_reader(std::io::BufReader::new(r));
    null_to_default(&mut d).map_err(|e| anyhow!(e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_leaves_the_default() {
        assert_eq!(decode_first::<Vec<u8>>(&b"null"[..]).unwrap(), Vec::<u8>::new());
        assert_eq!(decode_first::<Vec<u8>>(&b" [1] garbage"[..]).unwrap(), [1u8]);
        decode_first::<Vec<u8>>(&b""[..]).unwrap_err();
    }
}
