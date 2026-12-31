//! The same data as in `gocompat/compat_test.go`.
use esm_encoding::decimal::STALE_NAN;
use esm_storage::storage::raw_row::RawRow;
use esm_storage::storage::tsid::Tsid;
use esm_storage::tenant::Tenant;

/// 2026-01-05T00:00:00Z
pub const START: i64 = 1_767_571_200_000;

/// It must match compatRand from Go.
pub struct Rand(u64);

impl Rand {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
}

/// Returns 4 overlapping sets of rows.
pub fn rows() -> [Vec<RawRow>; 4] {
    let mut rowss: [Vec<RawRow>; 4] = Default::default();
    let mut r = Rand(1);
    let mut add = |r: &mut Rand, metric_id: u64, i: i64, timestamp: i64, value: f64, precision_bits: u8| {
        let n = if i % 10 == 0 { r.next(4) } else { i as u64 / 700 % 4 };
        let tsid = Tsid {
            tenant: Tenant {},
            metric_group_id: metric_id % 7,
            job_id: (metric_id % 3) as u32,
            instance_id: (metric_id % 5) as u32,
            metric_id,
        };
        rowss[n as usize].push(RawRow { tsid, timestamp, value, precision_bits });
    };
    let jitter: Vec<i64> = (0..3000).map(|_| r.next(900) as i64).collect();
    for id in 0..40 {
        let mut v = 50;
        for (i, jitter) in (0..).zip(&jitter) {
            v += r.next(11) as i64 - 5;
            add(&mut r, id, i, START + i * 1000 + jitter, v as f64, 64);
        }
    }
    for id in 100..110 {
        for i in 0..500 {
            let v = r.next(1000) as f64 / 10.0;
            add(&mut r, id, i, START + id as i64 + i * 15000, v, 64);
        }
    }
    for id in 1000..4000 {
        for i in 0..=(id % 3) as i64 {
            let ts = START + i * 10000 + r.next(5000) as i64;
            let v = r.next(1_000_000_000) as f64 / 1e3;
            add(&mut r, id, i, ts, v, 64);
        }
    }
    let mut c = 0;
    for i in 0..30000 {
        c += r.next(100_000);
        add(&mut r, 5000, i, START + i * 2000, c as f64, 64);
    }
    let special = [f64::INFINITY, f64::NEG_INFINITY, STALE_NAN, 0.0, 1e-30, -1e30];
    for i in 0..9000 {
        let ts = START + i * 5000;
        add(&mut r, 5001, i, ts, 42.5, 64);
        add(&mut r, 5002, i, ts, (i * 3) as f64, 64);
        add(&mut r, 5003, i, ts, ((i % 50) * (i % 50) * 1_234_567) as f64, 64);
        for (id, precision_bits) in [(5004, 5), (5005, 30)] {
            let ts = ts + r.next(4000) as i64;
            let v = r.next(1_000_000) as f64;
            add(&mut r, id, i, ts, v, precision_bits);
        }
        if i < 60 {
            add(&mut r, 5006, i, ts, special[i as usize % 6], 64);
        }
    }
    rowss
}

pub const BENCH_ROWS: usize = 100_000;
const BENCH_SERIES: usize = 40_000;
pub const BENCH_PARTS: usize = 15;

/// Returns rows for 4000 hosts with 10 metrics each, scraped every 10 seconds.
pub fn bench_rows() -> Vec<Vec<RawRow>> {
    let mut r = Rand(1);
    let mut values: Vec<i64> = (0..BENCH_SERIES).map(|_| r.next(100) as i64).collect();
    let mut rowss = vec![Vec::new(); BENCH_PARTS];
    for n in 0..BENCH_ROWS * BENCH_PARTS {
        let id = n % BENCH_SERIES;
        values[id] = (values[id] + r.next(3) as i64 - 1).clamp(0, 100);
        let id64 = id as u64;
        rowss[n / BENCH_ROWS].push(RawRow {
            tsid: Tsid {
                tenant: Tenant {},
                metric_group_id: (id64 % 10 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15),
                job_id: 0,
                instance_id: ((id64 / 10 + 1).wrapping_mul(0x9E37_79B1)) as u32,
                metric_id: 1_767_571_200_000_000_000 + id64,
            },
            timestamp: START + (n / BENCH_SERIES) as i64 * 10000,
            value: values[id] as f64,
            precision_bits: 64,
        });
    }
    rowss
}

/// Generates parts with 100 rows for each of 4000 series.
pub struct MediumRows {
    r: Rand,
    values: Vec<i64>,
}

impl MediumRows {
    pub fn new() -> Self {
        Self { r: Rand(1), values: vec![0; 4000] }
    }

    /// Returns rows for the part with the given index. The parts must be generated in order.
    pub fn next_part(&mut self, part: i64) -> Vec<RawRow> {
        let mut rows = Vec::new();
        for (id, v) in self.values.iter_mut().enumerate() {
            for i in 0..100 {
                *v = (*v + self.r.next(3) as i64 - 1).clamp(0, 100);
                let timestamp = START + (part * 100 + i) * 10000;
                let tsid = Tsid { metric_id: id as u64, ..Tsid::default() };
                rows.push(RawRow { tsid, timestamp, value: *v as f64, precision_bits: 64 });
            }
        }
        rows
    }
}
