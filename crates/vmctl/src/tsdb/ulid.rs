//! The ids of blocks.

// Copyright 2016 The Oklog Authors
// Licensed under the Apache License, Version 2.0, see LICENSE.
// Translated from Go to Rust and modified.

use std::fmt;

use serde::{Deserialize, Deserializer, de::Error as _};

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const LEN: usize = 26;

/// Its text consists of 26 digits with the base 32.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Ulid(u128);

impl Ulid {
    /// `ulid.ParseStrict`. It is used for all the ids, while Go accepts wrong characters in JSON.
    pub fn parse(s: &str) -> Result<Ulid, &'static str> {
        let s = s.as_bytes();
        if s.len() != LEN {
            return Err("ulid: bad data size when unmarshaling");
        }
        let mut id = 0u128;
        for c in s {
            let digit = ALPHABET.iter().position(|a| *a == c.to_ascii_uppercase());
            id = id << 5 | digit.ok_or("ulid: bad data characters when unmarshaling")? as u128;
        }
        // 26 digits have 130 bits.
        if s[0] > b'7' {
            return Err("ulid: overflow when unmarshaling");
        }
        Ok(Ulid(id))
    }
}

impl fmt::Display for Ulid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let digits = (0..LEN).rev().map(|i| char::from(ALPHABET[(self.0 >> (5 * i) & 31) as usize]));
        f.write_str(&digits.collect::<String>())
    }
}

impl<'de> Deserialize<'de> for Ulid {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ulid::parse(&String::deserialize(d)?).map_err(D::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats() {
        for s in ["01JFJBS3YP1SHZ3PJQ6HK76EC3", "00000000000000000000000000", "7ZZZZZZZZZZZZZZZZZZZZZZZZZ"] {
            assert_eq!(Ulid::parse(s).unwrap().to_string(), s);
        }
        assert_eq!(Ulid::parse("01jfjbs3yp1shz3pjq6hk76ec3").unwrap().to_string(), "01JFJBS3YP1SHZ3PJQ6HK76EC3");
        for s in
            ["", "wal", "8ZZZZZZZZZZZZZZZZZZZZZZZZZ", "01JFJBS3YP1SHZ3PJQ6HK76ECU", "01JFJBS3YP1SHZ3PJQ6HK76EC\u{e9}"]
        {
            assert!(Ulid::parse(s).is_err(), "{s}");
        }
    }
}
