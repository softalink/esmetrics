//! `app/vminsert/opentelemetry`: OTLP metrics over HTTP.
use anyhow::{Result, bail};
use esm_http::httpserver::Request;
use esm_protocol::protoparser::opentelemetry::{firehose, stream};

use crate::common::{At, protocol_metrics};
use crate::prompb_insert::insert_write_request;
use crate::request::{content_encoding, extra_labels};

protocol_metrics!(METRICS, "opentelemetry", true);

pub(crate) fn insert_handler(at: At, req: &mut Request) -> Result<()> {
    let extra_labels = extra_labels(req)?;
    let encoding = content_encoding(req);
    let mut process_body: Option<stream::ProcessBody> = None;
    if req.header("Content-Type") == "application/json" {
        if req.header("X-Amz-Firehose-Protocol-Version").is_empty() {
            bail!("json encoding isn't supported for opentelemetry format. Use protobuf encoding");
        }
        process_body = Some(firehose::process_request_body);
    }
    stream::parse_stream(&mut req.body, &encoding, process_body, |wr| {
        insert_write_request(at, &METRICS, wr, &extra_labels)
    })
}
