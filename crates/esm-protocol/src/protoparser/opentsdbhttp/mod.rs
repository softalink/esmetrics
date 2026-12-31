//! `lib/protoparser/opentsdbhttp`: the OpenTSDB HTTP `/api/put` JSON format.
pub mod stream;

use crate::protoparser::go_int64;
use std::borrow::Cow;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result, bail};
use esm_runtime::errorf;
use esm_runtime::metrics::{Counter, get_or_create_counter};

pub use super::rows::{Row, Rows};
use crate::fastjson::Value;
use crate::prompb::Label;
use crate::{fastfloat, quote_bytes as q};

static INVALID_LINES: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_rows_invalid_total{type=\"opentsdbhttp\"}"));
inventory::submit! { esm_runtime::metrics::Init(|| { LazyLock::force(&INVALID_LINES); }) }

fn get_float64(v: &Value) -> Result<f64> {
    match v {
        Value::Number(_) => v.float64(),
        Value::String(s) => fastfloat::parse(s).with_context(|| format!("cannot parse value {}", q(s))),
        _ => bail!("value doesn't contain float64; it contains {}", v.type_name()),
    }
}

impl<'a> Rows<'a> {
    /// Fills the rows from an object or an array of objects. Invalid entries are logged and skipped.
    pub(crate) fn unmarshal_opentsdbhttp(&mut self, v: &'a Value<'a>) {
        self.clear();
        let items = match v {
            Value::Object(_) => std::slice::from_ref(v),
            Value::Array(a) => a,
            _ => {
                errorf!("OpenTSDB JSON must be either object or array; got {}; body={}", v.type_name(), v);
                INVALID_LINES.inc();
                return;
            }
        };
        for o in items {
            let tags_start = self.tags.len();
            if let Err(e) = self.unmarshal_opentsdbhttp_row(o) {
                self.tags.truncate(tags_start);
                errorf!("cannot unmarshal OpenTSDB object {}: {:#}", o, e);
                INVALID_LINES.inc();
            }
        }
    }

    fn unmarshal_opentsdbhttp_row(&mut self, o: &'a Value<'a>) -> Result<()> {
        let metric = o.get_string_bytes("metric");
        if metric.is_empty() {
            bail!("missing `metric` in {o}");
        }
        let timestamp = match o.get("timestamp") {
            Some(ts) => go_int64(get_float64(ts).with_context(|| format!("invalid `timestamp` in {o}"))?),
            None => 0,
        };
        let Some(value) = o.get("value") else {
            bail!("missing `value` in {o}");
        };
        let value = get_float64(value).with_context(|| format!("invalid `value` in {o}"))?;
        let tags_start = self.tags.len();
        if let Some(tags) = o.get("tags") {
            for (k, v) in tags.object().with_context(|| format!("invalid `tags` in {o}"))? {
                let Value::String(v) = v else {
                    bail!("cannot parse tags {tags}: tag value must be string; got {}; value={v}", v.type_name());
                };
                if !k.is_empty() && !v.is_empty() {
                    self.tags.push(Label::new(&**k, &**v));
                }
            }
        }
        self.push(Cow::Borrowed(metric), tags_start, value, timestamp);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
