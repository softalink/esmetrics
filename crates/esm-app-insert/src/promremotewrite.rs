//! `app/vminsert/promremotewrite`: Prometheus remote write.
use anyhow::Result;
use esm_http::httpserver::Request;
use esm_protocol::protoparser::promremotewrite::stream;

use crate::common::{At, protocol_metrics};
use crate::prompb_insert::insert_write_request;
use crate::request::extra_labels;

protocol_metrics!(METRICS, "promremotewrite", true);

pub(crate) fn insert_handler(at: At, req: &mut Request) -> Result<()> {
    let extra_labels = extra_labels(req)?;
    let is_vm_remote_write = req.header("Content-Encoding") == "zstd";
    stream::parse(&mut req.body, is_vm_remote_write, |wr| insert_write_request(at, &METRICS, wr, &extra_labels))
}
