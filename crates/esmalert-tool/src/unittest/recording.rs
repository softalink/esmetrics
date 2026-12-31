//! The cases of `metricsql_expr_test`.
use anyhow::{Context as _, Result, bail};
use esm_alert::datasource::{Label, Querier, QuerierBuilder, QuerierParams};
use esm_gotemplate::time::Time;
use esm_http::url::Values;
use esm_runtime::gofmt::Quoted;
use esm_util::contextutil::Context;
use metricsql::Expr;

use super::file::MetricsqlTestCase;
use super::types::{ParsedSample, parsed_samples_string};

/// The labels of an expected sample.
fn parse_labels(s: &str) -> Result<Vec<Label>> {
    if s.is_empty() {
        return Ok(Vec::new());
    }
    let expr = metricsql::parse(s).with_context(|| format!("failed to parse labels {}", Quoted(s)))?;
    let Expr::Metric(metric) = &expr else { bail!("got invalid exp_samples: {}", Quoted(s)) };
    if metric.label_filterss.len() > 1 {
        bail!("got invalid exp_samples: {}", Quoted(s));
    }
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let filters = metric.label_filterss.iter().flatten();
    Ok(filters.map(|f| Label::new(text(&f.label), text(&f.value))).collect())
}

/// Sorts the labels, and the samples by their labels.
fn sorted(mut samples: Vec<ParsedSample>) -> Vec<ParsedSample> {
    samples.iter_mut().for_each(|s| s.labels.sort_by(|a, b| a.name.cmp(&b.name)));
    samples.sort_by(|a, b| a.labels.cmp(&b.labels));
    samples
}

fn check_case(ctx: &Context, t: &MetricsqlTestCase, querier: &dyn Querier, start: Time) -> Result<()> {
    let eval_time = t.eval_time.unwrap_or_default();
    let expr = Quoted(&t.expr);
    let (result, _) = querier
        .query(ctx, &t.expr, start + eval_time)
        .with_context(|| format!("    expr: {expr}, time: {eval_time}, err"))?;
    let got = result
        .data
        .into_iter()
        .map(|m| ParsedSample { labels: m.labels, value: m.values.first().copied().unwrap_or_default() });
    let want: Vec<ParsedSample> = t
        .exp_samples
        .iter()
        .map(|s| Ok(ParsedSample { labels: parse_labels(&s.labels)?, value: s.value }))
        .collect::<Result<_>>()
        .with_context(|| format!("\n    expr: {expr}, time: {eval_time}, err"))?;
    let (want, got) = (sorted(want), sorted(got.collect()));
    if want != got {
        let (want, got) = (parsed_samples_string(&want), parsed_samples_string(&got));
        bail!("\n    expr: {expr}, time: {eval_time},\n        exp: {want}\n        got: {got}");
    }
    Ok(())
}

/// The errors of the cases which failed.
pub(super) fn check_metricsql_cases(
    ctx: &Context,
    cases: &[MetricsqlTestCase],
    q: &dyn QuerierBuilder,
    start: Time,
) -> Vec<anyhow::Error> {
    let mut query_params = Values::default();
    query_params.set("nocache", "1");
    query_params.set("latency_offset", "1ms");
    let params = QuerierParams { query_params, data_source_type: "prometheus".to_owned(), ..QuerierParams::default() };
    let querier = q.build_with_params(params);
    cases.iter().filter_map(|t| check_case(ctx, t, &*querier, start).err()).collect()
}
