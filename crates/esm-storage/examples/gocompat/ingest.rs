//! The benchmark for ingestion of samples shaped like TSBS cpu-only rows: 10 tags shared by 10 fields.
use std::hint::black_box;
use std::path::Path;
use std::time::{Duration, Instant};

use esm_storage::storage::metric_name::{marshal_metric_group_raw, marshal_metric_name_raw};
use esm_storage::storage::{MetricRow, OpenOptions, Sample, Storage};
use esm_storage::tenant::Tenant;

use crate::data::{Rand, START};
use crate::storage::metrics;

const HOSTS: usize = 4000;
const WORKERS: usize = 4;
const TAGS: [&str; 10] = [
    "hostname",
    "region",
    "datacenter",
    "rack",
    "os",
    "arch",
    "team",
    "service",
    "service_version",
    "service_environment",
];
const FIELDS: [&str; 10] =
    ["user", "system", "idle", "nice", "iowait", "irq", "softirq", "steal", "guest", "guest_nice"];

/// Returns values similar to the ones from TSBS.
fn tag_value(host: usize, tag: usize) -> String {
    match tag {
        0 => format!("host_{host}"),
        1 => format!("eu-central-{}", host % 9),
        2 => format!("eu-central-{}{}", host % 9, ["a", "b", "c"][host % 3]),
        3 => format!("{}", host * 7 % 100),
        4 => "Ubuntu16.04LTS".to_owned(),
        5 => "x64".to_owned(),
        6 => ["SF", "NYC", "LON", "CHI"][host % 4].to_owned(),
        7 => format!("{}", host * 3 % 20),
        8 => format!("{}", host % 2),
        _ => ["production", "staging", "test"][host % 3].to_owned(),
    }
}

/// Returns the CPU time of the process with the precision of 10ms.
fn process_cpu_nanos() -> u64 {
    let stat = std::fs::read_to_string("/proc/self/stat").expect("stat must be readable");
    let fields: Vec<_> = stat.rsplit(')').next().unwrap_or_default().split_whitespace().collect();
    (fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()) * 10_000_000
}

fn peak_rss() -> String {
    let status = std::fs::read_to_string("/proc/self/status").expect("status must be readable");
    status.lines().find_map(|line| line.strip_prefix("VmHWM:")).unwrap_or("?").trim().to_owned()
}

/// Updates values in the same way as Go.
fn next_value(r: &mut Rand, value: &mut i64) -> f64 {
    *value = (*value + r.next(3) as i64 - 1).clamp(0, 100);
    *value as f64
}

/// Ingests the same samples as `TestGoCompatIngestBench`.
///
/// `mode` is `shared` for the API with shared labels, or `rows` for separate rows.
pub fn run(dir: &Path, mode: &str) {
    let steps: usize = std::env::var("GOCOMPAT_STEPS").ok().and_then(|s| s.parse().ok()).expect("GOCOMPAT_STEPS");
    let is_generate_only = std::env::var_os("GOCOMPAT_GENERATE_ONLY").is_some();
    // Raw labels are created in advance, since this is the work of insert handlers.
    let labels: Vec<Vec<u8>> = (0..HOSTS)
        .map(|host| {
            let mut dst = Vec::new();
            for (i, key) in TAGS.iter().enumerate() {
                marshal_metric_name_raw(&mut dst, Tenant {}, [(key.as_bytes(), tag_value(host, i).as_bytes())]);
            }
            dst
        })
        .collect();
    let groups = FIELDS.map(|field| format!("cpu_usage_{field}").into_bytes());
    let opts = OpenOptions { retention: Duration::from_secs(10 * 365 * 24 * 3600), ..OpenOptions::default() };
    let s = (!is_generate_only).then(|| Storage::must_open(dir.join(format!("rust-ingest-{mode}")), opts));

    let (start, start_cpu) = (Instant::now(), process_cpu_nanos());
    std::thread::scope(|scope| {
        for (worker, labels) in labels.chunks(HOSTS / WORKERS).enumerate() {
            let (s, groups) = (s.as_deref(), &groups);
            let add = if mode == "rows" { add_rows } else { add_shared };
            scope.spawn(move || add(s, Rand::new(worker as u64), steps, labels, groups));
        }
    });
    let samples = steps * HOSTS * FIELDS.len();
    let (ingested, ingested_cpu) = (start.elapsed(), process_cpu_nanos() - start_cpu);
    if let Some(s) = s {
        let m = metrics(&s);
        s.must_close();
        assert_eq!((m.rows_added_total, m.new_timeseries_created), (samples as u64, (HOSTS * FIELDS.len()) as u64));
    }
    let per_sample = |nanos: u64| nanos as f64 / samples as f64;
    println!(
        "rust {}M samples ({mode}): ingest {:.1} cpu-ns/sample, {:.1} wall-ns/sample; with close {:.1} cpu-ns/sample; peak RSS {}",
        samples / 1_000_000,
        per_sample(ingested_cpu),
        per_sample(ingested.as_nanos() as u64),
        per_sample(process_cpu_nanos() - start_cpu),
        peak_rss()
    );
}

fn add_shared(s: Option<&Storage>, mut r: Rand, steps: usize, labels: &[Vec<u8>], groups: &[Vec<u8>; 10]) {
    let mut values = vec![[0; 10]; labels.len()];
    for step in 0..steps {
        let timestamp = START + step as i64 * 10000;
        // An inserter per request.
        let mut inserter = s.map(|s| s.rows_inserter(64));
        for (labels, values) in labels.iter().zip(&mut values) {
            let samples: [Sample<'_>; 10] = std::array::from_fn(|i| Sample {
                metric_group: &groups[i],
                timestamp,
                value: next_value(&mut r, &mut values[i]),
            });
            match &mut inserter {
                Some(inserter) => inserter.add(labels, &samples),
                None => _ = black_box(&samples),
            }
        }
    }
}

fn add_rows(s: Option<&Storage>, mut r: Rand, steps: usize, labels: &[Vec<u8>], groups: &[Vec<u8>; 10]) {
    let new_row = |labels: &Vec<u8>, group: &Vec<u8>| {
        let mut metric_name_raw = labels.clone();
        marshal_metric_group_raw(&mut metric_name_raw, group);
        MetricRow { metric_name_raw, timestamp: 0, value: 0.0 }
    };
    let mut mrs: Vec<_> =
        labels.iter().flat_map(|labels| groups.iter().map(move |group| new_row(labels, group))).collect();
    let mut values = vec![0; mrs.len()];
    for step in 0..steps {
        for (mr, value) in mrs.iter_mut().zip(&mut values) {
            mr.timestamp = START + step as i64 * 10000;
            mr.value = next_value(&mut r, value);
        }
        match s {
            Some(s) => s.add_rows(&mrs, 64),
            None => _ = black_box(&mrs),
        }
    }
}
