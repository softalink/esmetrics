//! The series of the tests.
use std::sync::LazyLock;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_alert::datasource::Label;
use esm_alert::esmalertutil::parse_float;
use esm_alert::remotewrite::{DebugClient, RemoteWriter, TimeSeries};
use esm_encoding::decimal::STALE_NAN;
use esm_gotemplate::time::{Duration, Time};
use esm_protocol::prompb::Sample;
use esm_runtime::gofmt::Quoted;
use metricsql::Expr;
use regex::Regex;

/// The items of a sequence, such as `1`, `1+` and `2x`.
static NUMBER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)[+x-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+|inf|nan|_)(?:e[+-]?[0-9]+)?[+x-]?").ok());

#[derive(Clone, Debug, Default)]
pub(super) struct Series {
    pub series: String,
    pub values: String,
}

/// A value of a series. An omitted one takes time only.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct SequenceValue {
    pub value: f64,
    pub is_omitted: bool,
}

impl SequenceValue {
    fn new(value: f64) -> Self {
        Self { value, is_omitted: false }
    }

    fn omitted() -> Self {
        Self { value: 0.0, is_omitted: true }
    }
}

/// Writes the series to the storage and makes them visible for queries.
pub(super) fn write_input_series(
    input: &[Series],
    interval: Duration,
    start: Time,
    client: &DebugClient,
) -> Result<()> {
    for series in parse_input_series(input, interval, start)? {
        client.push(series).context("failed to send to storage")?;
    }
    esm_app_storage::debug_flush();
    Ok(())
}

pub(super) fn parse_input_series(input: &[Series], interval: Duration, start: Time) -> Result<Vec<TimeSeries>> {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let parse = |data: &Series| {
        let expr = metricsql::parse(&data.series).with_context(|| format!("failed to parse series {}", data.series))?;
        let values = parse_input_value(&data.values, true)
            .with_context(|| format!("failed to parse input series value {}", data.values))?;
        let filters = match &expr {
            Expr::Metric(m) if m.label_filterss.len() == 1 => &m.label_filterss[0],
            // Go wraps an absent error here.
            _ => bail!("got invalid input series {}: %!w(<nil>)", data.series),
        };
        let mut samples = Vec::new();
        let mut ts = start;
        for v in values {
            if !v.is_omitted {
                samples.push(Sample { timestamp: ts.unix_millis(), value: v.value });
            }
            ts = ts + interval;
        }
        let labels = filters.iter().map(|f| Label::new(text(&f.label), text(&f.value))).collect();
        Ok(TimeSeries { labels, samples })
    };
    input.iter().map(parse).collect()
}

fn parse_int(s: &str) -> Result<i64> {
    s.parse().map_err(|_| anyhow!("strconv.ParseInt: parsing {}: invalid syntax", Quoted(s)))
}

/// The number and the operation after it.
fn split_operation(s: &str) -> (&str, char) {
    // The matches are ASCII and not empty.
    let (number, operation) = s.split_at(s.len().saturating_sub(1));
    (number, operation.chars().next().unwrap_or_default())
}

/// Parses values like `1`, or `1+1x1 _ -4 3+20x1`.
pub(super) fn parse_input_value(input: &str, is_origin: bool) -> Result<Vec<SequenceValue>> {
    if input.trim().is_empty() {
        bail!("values cannot be an empty string");
    }
    let number = NUMBER.as_ref().ok_or_else(|| anyhow!("BUG: invalid regexp for numbers"))?;
    let mut res = Vec::new();
    for item in input.split_whitespace() {
        if item == "stale" {
            res.push(SequenceValue::new(STALE_NAN));
            continue;
        }
        if item.contains("stale") {
            bail!("stale metric doesn't support operations");
        }
        let vals: Vec<&str> = number.find_iter(item).map(|m| m.as_str()).collect();
        match vals[..] {
            ["_"] => res.push(SequenceValue::omitted()),
            [v] => res.push(SequenceValue::new(parse_float(v)?)),
            [first, second] => add_pair(&mut res, first, second, is_origin)?,
            [first, second, third] => {
                let values = parse_input_value(&format!("{second}{third}"), false)?;
                let (number, operation) = split_operation(first);
                let v = parse_float(number)?;
                res.extend(
                    values.iter().map(|r| SequenceValue::new(if operation == '+' { r.value + v } else { v - r.value })),
                );
            }
            _ => bail!("unsupported input {input}"),
        }
    }
    Ok(res)
}

/// Adds the values of `1+2` or `1x2`.
fn add_pair(res: &mut Vec<SequenceValue>, first: &str, second: &str, is_origin: bool) -> Result<()> {
    let (number, operation) = split_operation(first);
    let count = parse_int(second)?;
    match operation {
        '+' => res.push(SequenceValue::new(parse_float(number)? + count as f64)),
        'x' if count < 0 => {}
        'x' if number == "_" => res.extend((0..count.max(1)).map(|_| SequenceValue::omitted())),
        'x' => {
            let v = parse_float(number)?;
            if is_origin && v != 0.0 {
                res.extend(parse_input_value(&format!("{number}+0x{second}"), false)?);
            } else {
                res.extend((0..=count).map(|i| SequenceValue::new(v * i as f64)));
            }
        }
        _ => bail!("got invalid operation {:b}", u32::from(operation)),
    }
    Ok(())
}
