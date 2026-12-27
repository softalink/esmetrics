//! `lib/protoparser/opentelemetry/firehose`: AWS Data Firehose requests carrying OTLP metrics.
use std::io::Write;

use anyhow::{Context, Result, bail};
use base64::engine::{GeneralPurpose, GeneralPurposeConfig};
use base64::{Engine, alphabet};
use vm_http::httpserver::{Request, ResponseWriter};
use vm_runtime::clock;

use crate::gojson::{Decoder, is_field};
use crate::promutil::json_string;
use crate::protobuf::read_varint;

/// Go's `base64.StdEncoding`, which ignores the unused bits of the last character.
const GO_BASE64: GeneralPurpose =
    GeneralPurpose::new(&alphabet::STANDARD, GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true));

/// The `data` of every record.
fn records(b: &[u8]) -> Result<Vec<Vec<u8>>> {
    let mut d = Decoder::new(b)?;
    let mut records: Vec<Vec<u8>> = Vec::new();
    d.object("firehose request", |d, key| {
        if !is_field(key, "Records") {
            d.skip();
            return Ok(());
        }
        d.slice(&mut records, |d, data| {
            d.object("firehose record", |d, key| {
                if !is_field(key, "Data") {
                    d.skip();
                } else if let Some(s) = d.str()? {
                    // Go's base64 decoder skips line breaks.
                    let s: Vec<u8> = s.bytes().filter(|c| !matches!(c, b'\r' | b'\n')).collect();
                    *data = GO_BASE64.decode(s)?;
                } else {
                    data.clear();
                }
                Ok(())
            })?;
            Ok(())
        })
    })?;
    Ok(records)
}

/// Concatenates the length-prefixed OTLP messages of the records into one.
pub fn process_request_body(b: &[u8]) -> Result<Vec<u8>> {
    let mut dst = Vec::new();
    for record in records(b).context("cannot unmarshal Firehose JSON in request body")? {
        let mut data = &record[..];
        while !data.is_empty() {
            let len_before = data.len();
            let message_len = read_varint(&mut data).ok().filter(|_| len_before - data.len() <= 5);
            let Some(message_len) = message_len else {
                bail!("failed to parse OpenTelemetry message: invalid varint");
            };
            if message_len > data.len() as u64 {
                bail!("failed to parse OpenTelemetry message: invalid message length");
            }
            let (message, rest) = data.split_at(message_len as usize);
            dst.extend_from_slice(message);
            data = rest;
        }
    }
    Ok(dst)
}

/// The JSON response body of a Firehose delivery; the `Content-Type` is `application/json`.
pub fn response_body(request_id: &str, timestamp_ms: i64, err: Option<&str>) -> String {
    let id = json_string(request_id);
    match err {
        None => format!(r#"{{"requestId": {id},"timestamp": {timestamp_ms}}}"#),
        Some(e) => format!(r#"{{"requestId": {id},"timestamp": {timestamp_ms},"errorMessage": {}}}"#, json_string(e)),
    }
}

/// Writes the response to a successfully processed OpenTelemetry request.
pub fn write_success_response(w: &mut ResponseWriter, r: &Request) {
    let request_id = r.header("X-Amz-Firehose-Request-Id");
    if request_id.is_empty() {
        // This isn't an AWS Firehose request.
        w.write_header(200);
        return;
    }
    let body = response_body(request_id, clock::now_nanos() / 1_000_000, None);
    w.set_header("Content-Type", "application/json");
    w.set_header("Content-Length", &body.len().to_string());
    // A failure means the client has gone.
    let _ = w.write_all(body.as_bytes());
}

#[cfg(test)]
mod tests;
