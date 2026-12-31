//! `app/vminsert/datadogv1`: DataDog `POST /api/v1/series`.
use anyhow::Result;
use esm_http::httpserver::Request;
use esm_protocol::prompb::Label;
use esm_protocol::protoparser::datadogutil::split_tag;
use esm_protocol::protoparser::datadogv1::{Series, stream};

use crate::common::{At, InsertCtx, Target, protocol_metrics};
use crate::relabel::Relabeler;
use crate::request::{content_encoding, extra_labels};

protocol_metrics!(METRICS, "datadogv1");

pub(crate) fn insert_handler(at: At, req: &mut Request) -> Result<()> {
    let extra_labels = extra_labels(req)?;
    let encoding = content_encoding(req);
    stream::parse(&mut req.body, &encoding, |series| insert_rows(at, series, &extra_labels))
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
        ctx.add_label("host", &ss.host);
        ctx.add_label("device", &ss.device);
        for tag in &ss.tags {
            let (mut name, value) = split_tag(tag);
            if name == "host" {
                name = "exported_host";
            }
            ctx.add_label(name, value);
        }
        for label in extra_labels {
            ctx.add_label(&label.name, &label.value);
        }
        if !ctx.try_prepare_labels(has_relabeling) {
            continue;
        }
        ctx.write_series(ss.points.iter().map(|p| (p.timestamp(), p.value())))?;
    }
    ctx.finish(&METRICS, rows_total)
}
