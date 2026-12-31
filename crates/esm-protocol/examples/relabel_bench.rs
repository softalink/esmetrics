//! The `replace` and `labelmap` cases of Go's `BenchmarkApplyRelabelConfigs`, read from the Go
//! test file so the inputs are the same.
//!
//! `relabel_bench <case> <iterations>` runs one case; compare its user CPU time with that of
//! `go test -c ./lib/promrelabel` run with
//! `-test.bench '^BenchmarkApplyRelabelConfigs$/^<case>$' -test.benchtime <iterations>x -test.cpu 1`.
use std::hint::black_box;

use esm_protocol::prompb::Label;
use esm_protocol::promrelabel::{finalize_labels, parse_relabel_configs_data, sort_labels};

/// The strings between double quotes in `s`; the inputs have no escapes.
fn quoted(s: &str) -> Vec<&str> {
    s.split('"').skip(1).step_by(2).collect()
}

fn main() {
    let mut args = std::env::args().skip(1);
    let case = args.next().expect("usage: relabel_bench <case> <iterations>");
    let iterations: u64 = args.next().and_then(|n| n.parse().ok()).expect("usage: relabel_bench <case> <iterations>");
    let reference = std::env::var("VM_REF").unwrap_or_else(|_| {
        format!(
            "{}/esmetrics-ref/{}/VictoriaMetrics",
            std::env::var("HOME").unwrap(),
            include_str!("../../../UPSTREAM").lines().next().unwrap()
        )
    });
    let source = std::fs::read_to_string(format!("{reference}/lib/promrelabel/relabel_timing_test.go")).unwrap().leak();
    let start = source.find(&format!("b.Run(\"{case}\"")).expect("unknown case");
    let body = &source[start..];
    let body = &body[..body[1..].find("b.Run(\"").map_or(body.len(), |n| n + 1)];
    let config = body.split('`').nth(1).unwrap();
    let labels = body.split_once("labelsFromStrings(").unwrap().1;
    let labels = quoted(&labels[..labels.find("b.ReportAllocs").unwrap()]);

    // Leaked, as the label vectors borrow from the rules.
    let pcs = Box::leak(Box::new(parse_relabel_configs_data(config.as_bytes()).unwrap()));
    let original: Vec<Label> =
        labels.chunks(2).map(|l| Label { name: l[0].as_bytes().into(), value: l[1].as_bytes().into() }).collect();
    // Only the kubernetes case leaves the labels as `apply` returns them.
    let finalize = case != "kubernetes";
    let run = |out: &mut Vec<Label>| {
        out.clear();
        out.extend_from_slice(&original);
        pcs.apply(out, 0);
        if finalize {
            finalize_labels(out);
            sort_labels(out);
        }
    };
    let mut want = Vec::new();
    run(&mut want);
    let mut out = Vec::new();
    for _ in 0..iterations {
        run(black_box(&mut out));
        assert!(out == want, "unexpected labels");
    }
}
