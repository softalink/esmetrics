//! Helpers over the request URI. They take plain strings, so any HTTP server can call them.
use std::num::IntErrorKind;

use anyhow::{Result, anyhow};
use esm_runtime::gofmt;

/// Splits a request URI into the percent-decoded path and query args, as Go's `net/url` does.
pub fn parse_request_uri(uri: &str) -> (String, Vec<(String, String)>) {
    let (path, query) = uri.split_once('?').unwrap_or((uri, ""));
    let args = query
        .split('&')
        .filter(|kv| !kv.is_empty() && !kv.contains(';'))
        .filter_map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            Some((unescape(k, true)?, unescape(v, true)?))
        })
        .collect();
    (unescape(path, false).unwrap_or_else(|| path.to_owned()), args)
}

fn unescape(s: &str, plus_is_space: bool) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let hex = |j: usize| (*b.get(j)? as char).to_digit(16);
                out.push((hex(i + 1)? * 16 + hex(i + 2)?) as u8);
                i += 2;
            }
            b'+' if plus_is_space => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// Returns the unix timestamp in milliseconds from the `timestamp` query arg value, or 0 without one.
pub fn get_timestamp(timestamp_arg: &str) -> Result<i64> {
    if timestamp_arg.is_empty() {
        return Ok(0);
    }
    timestamp_arg.parse().map_err(|e: std::num::ParseIntError| {
        let cause = match e.kind() {
            IntErrorKind::PosOverflow | IntErrorKind::NegOverflow => "value out of range",
            _ => "invalid syntax",
        };
        let quoted = gofmt::quote(timestamp_arg);
        anyhow!("cannot parse `timestamp={timestamp_arg}` query arg: strconv.ParseInt: parsing {quoted}: {cause}")
    })
}

/// Returns the response body if the `get_vm_proto_version` query arg asks for the protocol version.
///
/// New vmagent versions skip the handshake.
pub fn handle_vm_proto_server_handshake(get_vm_proto_version_arg: &str) -> Option<&'static str> {
    (!get_vm_proto_version_arg.is_empty()).then_some("1")
}

#[cfg(test)]
mod timestamp_tests {
    use super::*;

    #[test]
    fn invalid_timestamps_are_reported_as_go_does() {
        for (arg, cause) in [("abc", "invalid syntax"), ("99999999999999999999", "value out of range")] {
            assert_eq!(
                format!("{:#}", get_timestamp(arg).unwrap_err()),
                format!("cannot parse `timestamp={arg}` query arg: strconv.ParseInt: parsing \"{arg}\": {cause}")
            );
        }
    }
}
