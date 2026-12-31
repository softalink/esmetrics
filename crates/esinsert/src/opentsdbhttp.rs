//! `app/vminsert/opentsdbhttp`: the HTTP `put` protocol of OpenTSDB.
use anyhow::{Context, Result, bail};
use esm_http::auth::Token;
use esm_http::httpserver::parse_tenant_path;
use esm_protocol::ingestserver::opentsdbhttp::HttpRequest;
use esm_protocol::protoparser::opentsdbhttp::stream;
use esm_protocol::protoparser::protoparserutil::{get_extra_labels, parse_request_uri};
use esm_runtime::gofmt::Quoted;

use crate::common::{insert_rows, protocol_metrics};

protocol_metrics!(METRICS, "opentsdbhttp");

/// Handles a request to the HTTP OpenTSDB server.
///
/// See <http://opentsdb.net/docs/build/html/api_http/put.html>
pub(crate) fn insert_handler(req: &mut HttpRequest<'_>) -> Result<()> {
    let (path, args) = parse_request_uri(&req.uri);
    let p = parse_tenant_path(&path).with_context(|| format!("cannot parse path {}", Quoted(&path)))?;
    if p.prefix != "insert" {
        // This is not our link.
        bail!("unexpected path requested on HTTP OpenTSDB server: {}", Quoted(&path));
    }
    let at = Token::new_possible_multitenant(&p.auth_token).context("auth error")?;
    match p.suffix.as_str() {
        "api/put" | "opentsdb/api/put" => {
            let extra_labels = get_extra_labels(&path, &args)?;
            stream::parse(&mut *req.body, &req.content_encoding, |rows| insert_rows(at, &METRICS, rows, &extra_labels))
        }
        _ => bail!("unexpected path requested on HTTP OpenTSDB server: {}", Quoted(&path)),
    }
}
