//! `app/vminsert/datadogv2`: DataDog `POST /api/v2/series`.
//!
//! See <https://docs.datadoghq.com/api/latest/metrics/#submit-metrics>
use anyhow::Result;
use esm_http::httpserver::Request;
use esm_protocol::prompb::Label;
use esm_protocol::protoparser::datadogutil::split_tag_bytes;
use esm_protocol::protoparser::datadogv2::{Series, stream};

use crate::common::{At, InsertCtx, Target, protocol_metrics};
use crate::relabel::Relabeler;
use crate::request::{content_encoding, extra_labels};

protocol_metrics!(METRICS, "datadogv2");

pub(crate) fn insert_handler(at: At, req: &mut Request) -> Result<()> {
    let extra_labels = extra_labels(req)?;
    let content_type = req.header("Content-Type").to_owned();
    let encoding = content_encoding(req);
    stream::parse(&mut req.body, &encoding, &content_type, |series| insert_rows(at, series, &extra_labels))
}

fn insert_rows(at: At, series: &[Series], extra_labels: &[Label<'_>]) -> Result<()> {
    let target = Target::current();
    let relabel = Relabeler::load();
    let mut ctx = InsertCtx::new(&target, &relabel, at);
    let has_relabeling = relabel.has_relabeling();
    let mut rows_total = 0;
    for ss in series {
        rows_total += ss.points.len();
        ctx.labels.clear();
        ctx.add_label("", &ss.metric);
        for rs in &ss.resources {
            ctx.add_label(&rs.r#type, &rs.name);
        }
        for tag in &ss.tags {
            let (mut name, value) = split_tag_bytes(tag);
            if name == b"host" {
                name = b"exported_host";
            }
            ctx.add_label(name, value);
        }
        ctx.add_label("source_type_name", &ss.source_type_name);
        for label in extra_labels {
            ctx.add_label(&label.name, &label.value);
        }
        if !ctx.try_prepare_labels(has_relabeling) {
            continue;
        }
        ctx.write_series(ss.points.iter().map(|p| (p.timestamp.wrapping_mul(1000), p.value)))?;
    }
    ctx.finish(&METRICS, rows_total)
}
