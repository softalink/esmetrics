//! `app/vmagent/csvimport`: `/api/v1/import/csv`.
use anyhow::Result;
use esm_http::auth::Token;
use esm_http::httpserver::Request;
use esm_protocol::protoparser::csvimport::stream;

use crate::common::{content_encoding, extra_labels, protocol_metrics};

protocol_metrics!(METRICS, "csvimport", tenants);

pub fn insert_handler(at: Option<&Token>, req: &mut Request) -> Result<()> {
    let at = at.copied();
    let extra_labels = extra_labels(req)?;
    let format = req.query().get("format").to_owned();
    let encoding = content_encoding(req);
    stream::parse(&mut req.body, &format, &encoding, move |rows| METRICS.push_rows(at.as_ref(), rows, &extra_labels))
}
