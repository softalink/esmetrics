//! `app/vmagent/opentsdbhttp`: the HTTP `put` protocol of OpenTSDB.
use anyhow::Result;
use esm_http::auth::Token;
use esm_protocol::ingestserver::opentsdbhttp::HttpRequest;
use esm_protocol::protoparser::opentsdbhttp::stream;
use esm_protocol::protoparser::protoparserutil::{get_extra_labels, parse_request_uri};

use crate::common::protocol_metrics;

protocol_metrics!(METRICS, "opentsdbhttp");

/// Handles a request to the HTTP OpenTSDB server.
///
/// See <http://opentsdb.net/docs/build/html/api_http/put.html>
pub fn insert_handler(at: Option<&Token>, req: &mut HttpRequest<'_>) -> Result<()> {
    let (path, args) = parse_request_uri(&req.uri);
    let extra_labels = get_extra_labels(&path, &args)?;
    stream::parse(&mut *req.body, &req.content_encoding, |rows| METRICS.push_rows(at, rows, &extra_labels))
}
