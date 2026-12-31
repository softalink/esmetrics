//! `app/vmagent/promremotewrite`: Prometheus and VictoriaMetrics remote write.
use anyhow::Result;
use esm_http::auth::Token;
use esm_http::httpserver::Request;
use esm_protocol::protoparser::promremotewrite::stream;

use crate::common::{extra_labels, protocol_metrics};

protocol_metrics!(METRICS, "promremotewrite", tenants, metadata);

pub fn insert_handler(at: Option<&Token>, req: &mut Request) -> Result<()> {
    let extra_labels = extra_labels(req)?;
    let is_vm_remote_write = req.header("Content-Encoding") == "zstd";
    stream::parse(&mut req.body, is_vm_remote_write, |wr| METRICS.push_write_request(at, wr, &extra_labels))
}
