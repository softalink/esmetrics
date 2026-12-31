//! Parser throughput on TSBS `cpu-only` lines: `cargo run --release --example influx_bench [file]`.
//! With a file argument the generated input is also written there, for the Go benchmark.
use std::fmt::Write;
use std::hint::black_box;
use std::time::Instant;

use esm_protocol::protoparser::influx::Rows;

const FIELDS: [&str; 10] = [
    "usage_user",
    "usage_system",
    "usage_idle",
    "usage_nice",
    "usage_iowait",
    "usage_irq",
    "usage_softirq",
    "usage_steal",
    "usage_guest",
    "usage_guest_nice",
];

fn input() -> String {
    let mut s = String::new();
    for i in 0..10_000u64 {
        let _ = write!(
            s,
            "cpu,hostname=host_{},region=eu-central-1,datacenter=eu-central-1b,rack={},os=Ubuntu16.10,arch=x86,team=SF,service={},service_version=1,service_environment=production ",
            i % 4000,
            i % 100,
            i % 20
        );
        for (j, f) in FIELDS.iter().enumerate() {
            let sep = if j == 0 { "" } else { "," };
            let _ = write!(s, "{sep}{f}={}i", (i * 7 + j as u64 * 13) % 101);
        }
        let _ = writeln!(s, " {}", 1_451_606_400_000_000_000u64 + i / 4000 * 10_000_000_000);
    }
    s
}

fn main() {
    let data = input();
    if let Some(path) = std::env::args().nth(1)
        && let Err(e) = std::fs::write(path, &data)
    {
        eprintln!("cannot write the input: {e}");
    }
    let mut rows = Rows::default();
    let mut scratch = Vec::new();
    let mut best = f64::MAX;
    for _ in 0..10 {
        let start = Instant::now();
        for _ in 0..50 {
            let mut r: Rows<'_> = rows.recycle();
            if let Err(e) = r.unmarshal(black_box(data.as_bytes()), &mut scratch, false) {
                panic!("unexpected error: {e:#}");
            }
            // Touch every row the way the insert layer does.
            let sum: f64 = r.iter().flat_map(|row| row.fields.iter().map(|f| f.value)).sum();
            black_box((sum, r.len()));
            rows = r.recycle();
        }
        best = best.min(start.elapsed().as_secs_f64() / 50.0);
    }
    println!(
        "{} bytes, {:.0} bytes/line, {:.2} GB/s",
        data.len(),
        data.len() as f64 / 1e4,
        data.len() as f64 / best / 1e9
    );
}
