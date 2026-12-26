//! `lib/protoparser/opentelemetry/firehose`: AWS Data Firehose requests carrying OTLP metrics.
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde_json::Value;

use crate::promutil::json_string;
use crate::protobuf::read_varint;
use crate::protoparser::datadogutil::{array, field, object};

/// Concatenates the length-prefixed OTLP messages of the records into one.
pub fn process_request_body(b: &[u8]) -> Result<Vec<u8>> {
    let records = || -> Result<Vec<Vec<u8>>> {
        let v: Value = serde_json::from_slice(b)?;
        if v.is_null() {
            return Ok(Vec::new());
        }
        let m = object(&v, "firehose request")?;
        array(m, "Records")?
            .iter()
            .map(|r| {
                if r.is_null() {
                    return Ok(Vec::new());
                }
                match field(object(r, "firehose record")?, "Data") {
                    None => Ok(Vec::new()),
                    Some(Value::String(s)) => Ok(base64::engine::general_purpose::STANDARD.decode(s)?),
                    Some(_) => Err(anyhow!("json: cannot unmarshal into []byte")),
                }
            })
            .collect()
    };
    let mut dst = Vec::new();
    for record in records().context("cannot unmarshal Firehose JSON in request body")? {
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

#[cfg(test)]
mod tests;
