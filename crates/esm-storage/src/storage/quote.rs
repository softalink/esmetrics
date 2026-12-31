//! Quoting of arbitrary bytes.
use esm_runtime::gofmt;

/// `strconv.Quote` for bytes, which may be invalid UTF-8: invalid bytes are written as `\xNN`.
pub(crate) fn quote_bytes(b: &[u8]) -> String {
    let mut quoted = String::from("\"");
    for chunk in b.utf8_chunks() {
        let valid = gofmt::quote(chunk.valid());
        quoted.push_str(&valid[1..valid.len() - 1]);
        for byte in chunk.invalid() {
            quoted.push_str(&format!("\\x{byte:02x}"));
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    #[test]
    fn quote_bytes() {
        assert_eq!(super::quote_bytes(b"a\"\xffb\n"), r#""a\"\xffb\n""#);
    }
}
