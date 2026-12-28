//! `app/vminsert/csvimport`: `/api/v1/import/csv`.
use anyhow::Result;
use vm_http::httpserver::Request;
use vm_protocol::protoparser::csvimport::stream;

use crate::common::{At, insert_rows, protocol_metrics};
use crate::request::{content_encoding, extra_labels};

protocol_metrics!(METRICS, "csvimport");

pub(crate) fn insert_handler(at: At, req: &mut Request) -> Result<()> {
    let extra_labels = extra_labels(req)?;
    let format = req.query().get("format").to_owned();
    let encoding = content_encoding(req);
    stream::parse(&mut req.body, &format, &encoding, move |rows| insert_rows(at, &METRICS, rows, &extra_labels))
}
