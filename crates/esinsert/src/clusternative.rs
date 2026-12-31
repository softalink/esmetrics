//! `app/vminsert/clusternative`: accepting data from other `vminsert` nodes in a multi-level cluster.
use std::borrow::Cow;
use std::sync::Arc;

use anyhow::{Context, Result};
use esm_http::auth::Token;
use esm_protocol::prompb::Label;
use esm_rpc::esinsertapi::{self, Server};
use esm_runtime::counter;
use esm_storage::storage::metric_name::unmarshal_bytes_fast;
use esm_storage::storage::{MetricRowRef, metricsmetadata};
use esm_storage::tenant::Tenant;

use crate::common::{InsertCtx, Target, protocol_metrics, write_metadata_rows};
use crate::flags::VMINSERT_CONNS_SHUTDOWN_DURATION;
use crate::relabel::Relabeler;

protocol_metrics!(METRICS, "clusternative");
// The name differs from the one of other protocols.
counter!(METADATA_INSERTED, r#"vm_metadata_inserted_total{type="clusternative"}"#);

/// Starts the server for other `vminsert` nodes at `addr`.
pub(crate) fn new_vminsert_server(addr: &str) -> Result<Server> {
    Server::new(addr, *VMINSERT_CONNS_SHUTDOWN_DURATION.get(), "clusternative", Arc::new(VminsertApi))
}

struct VminsertApi;

/// Replaces `labels` with the ones of the raw metric name, the metric group being the first. Returns the tenant.
///
/// This gives the same labels as `MetricName::unmarshal_raw`, but they borrow the name.
fn unmarshal_labels<'a>(labels: &mut Vec<Label<'a>>, metric_name_raw: &'a [u8]) -> Result<Token> {
    let (Tenant { account_id, project_id }, mut src) = Tenant::split_raw_name(metric_name_raw)?;
    labels.clear();
    labels.push(Label::new("", ""));
    while !src.is_empty() {
        let (key, tail) = unmarshal_bytes_fast(src).context("cannot decode key")?;
        let (value, tail) = unmarshal_bytes_fast(tail).context("cannot decode value")?;
        src = tail;
        match key {
            b"" => labels[0].value = Cow::Borrowed(value),
            b"__name__" => labels[0].value.to_mut().extend_from_slice(value),
            _ if value.is_empty() => {}
            _ => labels.push(Label { name: Cow::Borrowed(key), value: Cow::Borrowed(value) }),
        }
    }
    if labels[0].value.is_empty() {
        labels.remove(0);
    }
    Ok(Token { account_id, project_id })
}

impl esinsertapi::Api for VminsertApi {
    fn write_rows(&self, rows: &[MetricRowRef<'_>]) -> Result<()> {
        let target = Target::current();
        let relabel = Relabeler::load();
        let mut ctx = InsertCtx::new(&target, &relabel, None);
        let has_relabeling = relabel.has_relabeling();
        for row in rows {
            let at =
                unmarshal_labels(&mut ctx.labels, row.metric_name_raw).context("cannot unmarshal MetricNameRaw")?;
            if ctx.try_prepare_labels(has_relabeling) {
                ctx.write_series_for(at, [(row.timestamp, row.value)])?;
            }
        }
        ctx.finish(&METRICS, rows.len())
    }

    fn write_metadata(&self, rows: &[metricsmetadata::Row]) -> Result<()> {
        METADATA_INSERTED.add(rows.len() as u64);
        write_metadata_rows(rows.iter().cloned())
    }

    fn is_read_only(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use esm_storage::storage::metric_name::{MetricName, marshal_metric_name_raw};

    use super::*;

    #[test]
    fn unmarshals_labels_like_metric_name() {
        let tenant = Tenant { account_id: 7, project_id: 9 };
        let long = |s: &[u8]| [&(s.len() as u16).to_be_bytes()[..], s].concat();
        let raw = |pairs: &[(&str, &str)]| {
            let mut name = Vec::new();
            marshal_metric_name_raw(&mut name, tenant, []);
            pairs.iter().for_each(|(k, v)| name.extend([long(k.as_bytes()), long(v.as_bytes())].concat()));
            name
        };
        for pairs in [
            &[][..],
            &[("", "cpu"), ("b", "1"), ("a", "2")],
            &[("b", "1"), ("", "cpu"), ("a", "2")],
            &[("b", "1"), ("a", "2")],
            &[("", "x"), ("", "cpu"), ("a", ""), ("a", "2")],
            &[("", "cpu"), ("__name__", "_x")],
        ] {
            let name = raw(pairs);
            let mut mn = MetricName::default();
            mn.unmarshal_raw(&name).unwrap();
            let mut want = vec![(Vec::new(), mn.metric_group.clone())];
            want.extend(mn.tags.iter().map(|t| (t.key.clone(), t.value.clone())));
            want.retain(|(_, value)| !value.is_empty());
            let mut labels = vec![Label::new("old", "label")];
            assert_eq!(unmarshal_labels(&mut labels, &name).unwrap(), Token { account_id: 7, project_id: 9 });
            let got: Vec<_> = labels.iter().map(|l| (l.name.to_vec(), l.value.to_vec())).collect();
            assert_eq!(got, want, "{pairs:?}");
        }
        let name = raw(&[("a", "b")]);
        for len in (0..name.len()).filter(|&len| len != Tenant::SIZE) {
            let err = unmarshal_labels(&mut Vec::new(), &name[..len]).unwrap_err();
            let want = MetricName::default().unmarshal_raw(&name[..len]).unwrap_err();
            assert_eq!(format!("{err:#}"), format!("{want:#}"));
        }
    }
}
