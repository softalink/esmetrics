//! `app/vminsert/opentsdbhttp`: the HTTP `put` protocol of OpenTSDB.
use anyhow::{Result, bail};
use esm_protocol::ingestserver::opentsdbhttp::HttpRequest;
use esm_protocol::protoparser::opentsdbhttp::stream;
use esm_protocol::protoparser::protoparserutil::{get_extra_labels, parse_request_uri};
use esm_runtime::gofmt::Quoted;

use crate::common::{At, insert_rows, protocol_metrics};

protocol_metrics!(METRICS, "opentsdbhttp");

/// Handles a request to the HTTP OpenTSDB server.
///
/// See <http://opentsdb.net/docs/build/html/api_http/put.html>
pub(crate) fn insert_handler(req: &mut HttpRequest<'_>) -> Result<()> {
    let (path, args) = parse_request_uri(&req.uri);
    match path.as_str() {
        "/opentsdb/api/put" | "/api/put" => {
            let extra_labels = get_extra_labels(&path, &args)?;
            stream::parse(&mut *req.body, &req.content_encoding, |rows| {
                insert_rows(At {}, &METRICS, rows, &extra_labels)
            })
        }
        _ => bail!("unexpected path requested on HTTP OpenTSDB server: {}", Quoted(&path)),
    }
}
