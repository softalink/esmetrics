//! Bit-for-bit comparison with Go v1.159.0 (amd64) on random inputs.
//!
//! `testdata/golden.txt.zst` is written by `testdata/golden_dump_test.go.txt`, which runs
//! inside Go's `app/vmselect/promql` through `go test -overlay`.

use std::sync::Arc;

use crate::gocompat::rand::Rand;
use crate::gocompat::{math, sort, strconv, time};
use crate::promql::rollup::{RollupArg, TimeseriesMap, get_rollup_configs, get_rollup_func};
use crate::promql::timeseries::Timeseries;
use crate::storage::MetricName;

fn golden(kind: &str) -> Vec<String> {
    let data = include_bytes!("../testdata/golden.txt.zst");
    let mut text = Vec::new();
    esm_encoding::zstd::decompress(&mut text, data).expect("cannot decompress the golden data");
    let text = String::from_utf8(text).expect("golden data must be UTF-8");
    let lines: Vec<String> = text.lines().filter_map(|l| l.strip_prefix(kind)).map(str::to_owned).collect();
    assert!(!lines.is_empty(), "no golden lines of kind {kind:?}");
    lines
}

/// Formats a float like the generator does; NaN payloads aren't compared.
fn hx(v: f64) -> String {
    if v.is_nan() { "n".to_owned() } else { format!("{:x}", v.to_bits()) }
}

fn hxs(values: &[f64]) -> String {
    values.iter().map(|&v| hx(v)).collect::<Vec<_>>().join(",")
}

fn floats(s: &str) -> Vec<f64> {
    s.split(',')
        .map(|v| if v == "n" { f64::NAN } else { f64::from_bits(u64::from_str_radix(v, 16).unwrap()) })
        .collect()
}

fn ints<T: std::str::FromStr<Err: std::fmt::Debug>>(s: &str) -> Vec<T> {
    s.split(',').filter(|v| !v.is_empty()).map(|v| v.parse().unwrap()).collect()
}

#[test]
fn math_matches_go() {
    let mut failures = Vec::new();
    for line in golden("M ") {
        let mut parts = line.split(' ');
        let x = f64::from_bits(u64::from_str_radix(parts.next().unwrap(), 16).unwrap());
        for part in parts {
            let (name, want) = part.split_once(':').unwrap();
            let got = match name {
                "exp" => math::exp(x),
                "ln" => math::ln(x),
                "log2" => math::log2(x),
                "log10" => math::log10(x),
                "sin" => math::sin(x),
                "cos" => math::cos(x),
                "tan" => math::tan(x),
                "asin" => math::asin(x),
                "acos" => math::acos(x),
                "atan" => math::atan(x),
                "sinh" => math::sinh(x),
                "cosh" => math::cosh(x),
                "tanh" => math::tanh(x),
                "asinh" => math::asinh(x),
                "acosh" => math::acosh(x),
                "atanh" => math::atanh(x),
                "pow10" => math::pow10(if x.is_nan() { i32::MIN } else { x.clamp(-400.0, 400.0) as i32 }),
                "f2i" => f64::from_bits(math::float_to_int(x) as u64),
                "f2u" => f64::from_bits(math::float_to_uint(x)),
                "powx" => math::pow(x, 0.3),
                "powy" => math::pow(1.7, x),
                _ => panic!("unknown function {name}"),
            };
            if hx(got) != want {
                failures.push(format!("{name}({x:e}) = {} want {want}", hx(got)));
            }
        }
    }
    assert!(failures.is_empty(), "{} mismatches: {:#?}", failures.len(), &failures[..failures.len().min(30)]);
}

#[test]
fn float_formatting_matches_go() {
    for line in golden("G ") {
        let mut parts = line.split(' ');
        let v = f64::from_bits(u64::from_str_radix(parts.next().unwrap(), 16).unwrap());
        assert_eq!(strconv::format_g(v), parts.next().unwrap(), "%g of {v:e}");
        assert_eq!(strconv::format_f(v), parts.next().unwrap(), "%f of {v:e}");
    }
}

#[test]
fn rand_matches_go() {
    for line in golden("R ") {
        let mut parts = line.split(' ');
        let seed: i64 = parts.next().unwrap().parse().unwrap();
        let name = parts.next().unwrap();
        let f: fn(&mut Rand) -> f64 = match name {
            "float64" => Rand::float64,
            "norm" => Rand::norm_float64,
            _ => Rand::exp_float64,
        };
        let mut r = Rand::new(seed);
        let mut got = Vec::new();
        for i in 0..20_000 {
            let v = f(&mut r);
            if i < 20 || i % 997 == 0 || v.abs() > 7.0 {
                got.push(v);
            }
        }
        assert_eq!(hxs(&got), parts.next().unwrap(), "seed={seed} {name}");
    }
}

#[test]
fn sort_permutations_match_go() {
    for line in golden("S ") {
        let mut parts = line.split(' ');
        let kind = parts.next().unwrap();
        let keys: Vec<i64> = ints(parts.next().unwrap());
        let want: Vec<usize> = ints(parts.next().unwrap());
        let mut idx: Vec<usize> = (0..keys.len()).collect();
        if kind == "0" {
            sort::sort_slice(&mut idx, |&a, &b| keys[a] < keys[b]);
        } else {
            sort::stable(&mut idx, |&a, &b| keys[a] < keys[b]);
        }
        assert_eq!(idx, want, "kind={kind} keys={keys:?}");
    }
}

#[test]
fn time_zone_offsets_match_go() {
    for line in golden("Z ") {
        let (name, offsets) = line.split_once(' ').unwrap();
        let loc = time::Location::load(name).unwrap();
        for pair in offsets.split(',') {
            let (ts, offset) = pair.split_once(':').unwrap();
            let ts: i64 = ts.parse().unwrap();
            assert_eq!(loc.offset(ts), offset.parse::<i64>().unwrap(), "{name} at {ts}");
        }
    }
}

#[test]
fn case_mapping_matches_go() {
    let want = golden("U ").remove(0);
    let mut got = Vec::new();
    for c in (0..=u32::from(char::MAX)).filter_map(char::from_u32) {
        let mut buf = [0; 4];
        let src = c.encode_utf8(&mut buf).as_bytes();
        let map = |b: Vec<u8>| u32::from(String::from_utf8(b).unwrap().chars().next().unwrap());
        let (u, l) = (map(strconv::to_upper(src)), map(strconv::to_lower(src)));
        if u != u32::from(c) || l != u32::from(c) {
            got.push(format!("{}:{u}:{l}", u32::from(c)));
        }
    }
    let got = got.join(",");
    let diff: Vec<_> = got.split(',').zip(want.split(',')).filter(|(a, b)| a != b).take(10).collect();
    assert!(got == want, "case mappings differ: {diff:?}");
}

#[test]
fn rollups_match_go() {
    let datasets: Vec<(Vec<i64>, Vec<f64>)> = golden("D ")
        .iter()
        .map(|line| {
            let (ts, vs) = line.split_once(' ').unwrap();
            (ints(ts), floats(vs))
        })
        .collect();
    let mut failures = Vec::new();
    for line in golden("F|") {
        let p: Vec<&str> = line.split('|').collect();
        let (q, d, ri) = (p[0], p[1].parse::<usize>().unwrap(), p[2].parse::<usize>().unwrap());
        let c: Vec<i64> = ints(p[4]);
        let (start, end, step, window, lookback) = (c[0], c[1], c[2], c[3], c[4]);
        let points = ((end - start) / step + 1) as usize;
        let shared: Arc<[i64]> = (0..points as i64).map(|i| start + i * step).collect();

        let expr = metricsql::parse(q).unwrap();
        let name = q.split('(').next().unwrap();
        let scalar = |x: f64| RollupArg::Series(vec![Timeseries { values: vec![x; points], ..Default::default() }]);
        let string = |s: &str| {
            let mut ts = Timeseries { values: vec![f64::NAN; points], ..Default::default() };
            ts.metric_name.metric_group = s.into();
            RollupArg::Series(vec![ts])
        };
        let me = || RollupArg::Rollup(metricsql::RollupExpr::new(expr.clone()));
        let takes_limit = name.starts_with("count_") && name != "count_over_time"
            || name.starts_with("share_")
            || name.starts_with("sum_") && name != "sum_over_time";
        let args = match name {
            "holt_winters" => vec![me(), scalar(0.3), scalar(0.6)],
            "predict_linear" => vec![me(), scalar(60.0)],
            "duration_over_time" => vec![me(), scalar(20.0)],
            "quantile_over_time" | "hoeffding_bound_lower" | "hoeffding_bound_upper" => vec![scalar(0.9), me()],
            "quantiles_over_time" => vec![string("phi"), scalar(0.1), scalar(0.9), me()],
            "count_values_over_time" => vec![string("v"), me()],
            "aggr_over_time" => vec![string(""), me()],
            _ if takes_limit => vec![me(), scalar(0.25)],
            _ => vec![me()],
        };
        let rf = get_rollup_func(name).unwrap().call(&args).unwrap();
        let (pre, rcs) =
            get_rollup_configs(name, rf, &expr, start, end, step, 10_000, window, lookback, shared.clone()).unwrap();
        assert_eq!(rcs.len(), p[3].parse::<usize>().unwrap(), "{q}");
        let (timestamps, values) = &datasets[d];
        let mut values = values.clone();
        pre.apply(&mut values, timestamps);

        let mut out = Vec::new();
        let mut extra = String::new();
        let scanned = match TimeseriesMap::new(name, false, &shared, &MetricName::default()) {
            Some(mut tsm) => {
                let scanned = rcs[ri].exec_timeseries_map(&mut tsm, &values, timestamps);
                let mut tss = Vec::new();
                tsm.append_timeseries_to(&mut tss);
                let mut lines: Vec<String> = tss
                    .iter()
                    .map(|ts| {
                        let label = String::from_utf8_lossy(&ts.metric_name.tags[0].value);
                        format!("{label}={}", hxs(&ts.values))
                    })
                    .collect();
                lines.sort();
                extra = lines.join(";");
                scanned
            }
            None => rcs[ri].exec(&mut out, &values, timestamps),
        };
        if scanned != p[5].parse::<u64>().unwrap() || hxs(&out) != p[6] || extra != p[7] {
            let first = hxs(&out).split(',').zip(p[6].split(',')).position(|(a, b)| a != b);
            failures.push(format!(
                "{q} data={d} config={:?} rollup={ri}: scanned {scanned}/{}, first differing point {first:?}",
                c, p[5]
            ));
        }
    }
    assert!(failures.is_empty(), "{} mismatches: {:#?}", failures.len(), &failures[..failures.len().min(30)]);
}
