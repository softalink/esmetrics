//! `app/vminsert/opentsdbhttp`: the HTTP `put` protocol of OpenTSDB.
use anyhow::{Context, Result, bail};
use vm_http::auth::Token;
use vm_http::httpserver::parse_tenant_path;
use vm_protocol::ingestserver::opentsdbhttp::HttpRequest;
use vm_protocol::protoparser::opentsdbhttp::stream;
use vm_protocol::protoparser::protoparserutil::{get_extra_labels, parse_request_uri};
use vm_runtime::gofmt::Quoted;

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
    let at = Token::new_possible_multitenant(&p.auth_token)
        .with_context(|| format!("auth error: cannot parse authToken {}", Quoted(&p.auth_token)))?;
    match p.suffix.as_str() {
        "api/put" | "opentsdb/api/put" => {
            let extra_labels = get_extra_labels(&path, &args)?;
            stream::parse(&mut *req.body, &req.content_encoding, |rows| insert_rows(at, &METRICS, rows, &extra_labels))
        }
        _ => bail!("unexpected path requested on HTTP OpenTSDB server: {}", Quoted(&path)),
    }
}
