//! Aggregate, transform and binary operator results compared bit for bit with Go.
//!
//! `testdata/golden_ops.txt.zst` is written by `testdata/golden_ops_dump_test.go.txt`, which
//! runs inside Go's `app/vmselect/promql` through `go test -overlay`. Both sides evaluate
//! the queries with the same minimal evaluator over the same input series.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use metricsql::Expr;

use crate::product::QueryTenants;
use crate::promql::aggr::{AggrFuncArg, get_aggr_func};
use crate::promql::aggr_incremental::{IncrementalAggrFuncContext, get_incremental_aggr_func_callbacks};
use crate::promql::binary_op::{BinaryOpFuncArg, get_binary_op_func};
use crate::promql::eval_config::{EvalConfig, eval_number, eval_string};
use crate::promql::timeseries::{Timeseries, sort_metric_tags};
use crate::promql::transform::{TransformFuncArg, get_transform_func};

type Data = HashMap<String, Vec<Timeseries>>;

fn lines() -> Vec<String> {
    let data = include_bytes!("../testdata/golden_ops.txt.zst");
    let mut text = Vec::new();
    esm_encoding::zstd::decompress(&mut text, data).expect("cannot decompress the golden data");
    String::from_utf8(text).expect("golden data must be UTF-8").lines().map(str::to_owned).collect()
}

fn eval(ec: &EvalConfig, data: &Data, e: &Expr) -> Result<Vec<Timeseries>> {
    let eval_args = |args: &[Expr]| args.iter().map(|a| eval(ec, data, a)).collect::<Result<Vec<_>>>();
    match e {
        Expr::Number(n) => Ok(eval_number(ec, n.n)),
        Expr::String(s) => Ok(eval_string(ec, &s.s)),
        Expr::Metric(me) => Ok(data[std::str::from_utf8(&me.label_filterss[0][0].value)?].clone()),
        Expr::Func(fe) => {
            let mut tfa = TransformFuncArg { ec, fe, args: eval_args(&fe.args)? };
            get_transform_func(&fe.name).ok_or_else(|| anyhow!("no transform {}", fe.name))?(&mut tfa)
        }
        Expr::AggrFunc(ae) => {
            let mut afa = AggrFuncArg { args: eval_args(&ae.args)?, ae, ec };
            get_aggr_func(&ae.name).ok_or_else(|| anyhow!("no aggr {}", ae.name))?(&mut afa)
        }
        Expr::BinaryOp(be) => {
            let left = eval(ec, data, &be.left)?;
            let right = eval(ec, data, &be.right)?;
            let mut bfa = BinaryOpFuncArg { be, left, right };
            get_binary_op_func(&be.op).ok_or_else(|| anyhow!("no op {}", be.op))?(&mut bfa)
        }
        _ => Err(anyhow!("unsupported expression {e}")),
    }
}

fn dump(mut tss: Vec<Timeseries>, ordered: bool) -> String {
    let mut lines: Vec<String> = tss
        .iter_mut()
        .map(|ts| {
            sort_metric_tags(&mut ts.metric_name);
            let mut s = String::from_utf8_lossy(&ts.metric_name.metric_group).into_owned() + "{";
            for tag in &ts.metric_name.tags {
                s += &format!("{}={};", String::from_utf8_lossy(&tag.key), String::from_utf8_lossy(&tag.value));
            }
            let values: Vec<String> = ts
                .values
                .iter()
                .map(|v| if v.is_nan() { "n".to_owned() } else { format!("{:x}", v.to_bits()) })
                .collect();
            s + "}" + &values.join(",")
        })
        .collect();
    if !ordered {
        lines.sort();
    }
    lines.join("\t")
}

fn parse_series(s: &str, timestamps: &Arc<[i64]>) -> Vec<Timeseries> {
    s.split('\t')
        .map(|line| {
            let (name, values) = line.rsplit_once('}').unwrap();
            let (group, tags) = name.split_once('{').unwrap();
            let values = values
                .split(',')
                .map(|v| if v == "n" { f64::NAN } else { f64::from_bits(u64::from_str_radix(v, 16).unwrap()) })
                .collect();
            let mut ts = Timeseries { values, timestamps: timestamps.clone(), ..Default::default() };
            ts.metric_name.metric_group = group.into();
            for tag in tags.split(';').filter(|t| !t.is_empty()) {
                let (k, v) = tag.split_once('=').unwrap();
                ts.metric_name.add_tag(k, v);
            }
            ts
        })
        .collect()
}

fn config() -> EvalConfig {
    let (start, step) = (1_600_000_000_000, 3_600_000);
    EvalConfig {
        start,
        end: start + step * 11,
        step,
        max_points_per_series: 1000,
        ..EvalConfig::new(QueryTenants::for_tests())
    }
}

fn inputs(ec: &EvalConfig) -> Data {
    let timestamps = ec.get_shared_timestamps();
    lines()
        .iter()
        .filter_map(|l| l.strip_prefix("I\t"))
        .map(|l| {
            let (name, series) = l.split_once('\t').unwrap();
            (name.to_owned(), parse_series(series, &timestamps))
        })
        .collect()
}

#[test]
fn functions_match_go() {
    let ec = config();
    let data = inputs(&ec);
    let mut failures = Vec::new();
    let mut n = 0;
    for line in lines().iter().filter_map(|l| l.strip_prefix("Q\t")) {
        let (q, want) = line.split_once('\t').unwrap();
        n += 1;
        let expr = metricsql::parse(q).unwrap();
        let got = match eval(&ec, &data, &expr) {
            Ok(tss) => dump(tss, q.starts_with("sort")),
            Err(err) => format!("E {err:#}"),
        };
        // Which duplicate series an error names depends on Go's map iteration order.
        let same = match want.split_once(": {") {
            Some((prefix, _)) if want.starts_with("E ") => got.starts_with(prefix),
            _ => got == want,
        };
        if !same {
            let (a, b): (Vec<_>, Vec<_>) = (got.split('\t').collect(), want.split('\t').collect());
            let i = a.iter().zip(&b).position(|(x, y)| x != y).unwrap_or(a.len().min(b.len()));
            failures.push(format!(
                "{q}: {} vs {} series\n got {:.300}\nwant {:.300}",
                a.len(),
                b.len(),
                a.get(i).unwrap_or(&""),
                b.get(i).unwrap_or(&"")
            ));
        }
    }
    assert!(n > 300, "too few queries: {n}");
    assert!(failures.is_empty(), "{} mismatches:\n{}", failures.len(), failures[..failures.len().min(12)].join("\n"));
}

/// The incremental aggregation must agree with the plain one on the same inputs.
#[test]
fn incremental_aggregation_matches_plain() {
    let ec = config();
    let data = inputs(&ec);
    for name in ["sum", "min", "max", "avg", "count", "sum2", "geomean", "group"] {
        for modifier in ["", " by (job)", " without (instance)"] {
            let q = format!("{name}(a){modifier}");
            let expr = metricsql::parse(&q).unwrap();
            let Expr::AggrFunc(ae) = &expr else { panic!("{q} must be an aggregate") };
            let plain = dump(eval(&ec, &data, &expr).unwrap(), false);
            let iafc = IncrementalAggrFuncContext::new(ae, get_incremental_aggr_func_callbacks(name).unwrap(), 1);
            for mut ts in data["a"].clone() {
                // The plain aggregation ignores empty series before grouping.
                if ts.values.iter().any(|v| !v.is_nan()) {
                    iafc.update_timeseries(&mut ts, 0);
                }
            }
            assert_eq!(dump(iafc.finalize_timeseries(), false), plain, "{q}");
        }
    }
}
