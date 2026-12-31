//! `lib/protoparser/datadogsketches`: DataDog `/api/beta/sketches`.
pub mod stream;

use anyhow::{Context, Result, anyhow};

use crate::protobuf::{Field, next_field};

#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub name: &'static str,
    pub value: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub value: f64,
    /// Milliseconds.
    pub timestamp: i64,
}

/// One series of the summary of a sketch.
#[derive(Clone, Debug, PartialEq)]
pub struct Metric {
    pub name: Vec<u8>,
    pub labels: Vec<Label>,
    pub points: Vec<Point>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sketch {
    pub metric: Vec<u8>,
    pub host: Vec<u8>,
    pub tags: Vec<Vec<u8>>,
    pub dogsketches: Vec<Dogsketch>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dogsketch {
    /// Seconds.
    pub ts: i64,
    pub cnt: i64,
    pub min: f64,
    pub max: f64,
    pub sum: f64,
    /// Bucket keys.
    pub k: Vec<i32>,
    /// Bucket counts.
    pub n: Vec<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SketchPayload {
    pub sketches: Vec<Sketch>,
}

const QUANTILES: [(f64, &str); 5] = [(0.5, "0.5"), (0.75, "0.75"), (0.9, "0.9"), (0.95, "0.95"), (0.99, "0.99")];

fn get<T>(v: Option<T>, what: &str) -> Result<T> {
    v.ok_or_else(|| anyhow!("cannot read {what}"))
}

fn text(f: &Field, what: &str) -> Result<Vec<u8>> {
    get(f.bytes(), what).map(<[u8]>::to_vec)
}

impl SketchPayload {
    pub fn unmarshal_protobuf(mut src: &[u8]) -> Result<Self> {
        let mut sp = Self::default();
        while !src.is_empty() {
            let f = next_field(&mut src).context("cannot read next field in SketchPayload message")?;
            if f.num == 1 {
                let data = get(f.bytes(), "Sketch data")?;
                sp.sketches.push(Sketch::unmarshal_protobuf(data).context("cannot unmarshal Sketch")?);
            }
        }
        Ok(sp)
    }
}

impl Sketch {
    fn unmarshal_protobuf(mut src: &[u8]) -> Result<Self> {
        let mut s = Self::default();
        while !src.is_empty() {
            let f = next_field(&mut src).context("cannot read next field in Sketch message")?;
            match f.num {
                1 => s.metric = text(&f, "metric")?,
                2 => s.host = text(&f, "host")?,
                4 => s.tags.push(text(&f, "tag")?),
                7 => {
                    let data = get(f.bytes(), "Dogsketch data")?;
                    s.dogsketches.push(Dogsketch::unmarshal_protobuf(data).context("cannot unmarshal Dogsketch")?);
                }
                _ => {}
            }
        }
        Ok(s)
    }

    /// The number of samples the summary of the sketch has.
    pub fn rows_count(&self) -> usize {
        (QUANTILES.len() + 2) * self.dogsketches.len()
    }

    /// The quantile, sum, count, min and max series of the sketch.
    pub fn to_summary(&self) -> Vec<Metric> {
        let points = |value: &dyn Fn(&Dogsketch) -> f64| {
            let point = |d: &Dogsketch| Point { value: value(d), timestamp: d.ts.wrapping_mul(1000) };
            self.dogsketches.iter().map(point).collect()
        };
        let quantile = |&(q, value): &(f64, &'static str)| Metric {
            name: self.metric.clone(),
            labels: vec![Label { name: "quantile", value }],
            points: points(&|d| d.quantile(q)),
        };
        let stat = |suffix: &str, value: &dyn Fn(&Dogsketch) -> f64| Metric {
            name: [&self.metric[..], b".", suffix.as_bytes()].concat(),
            labels: Vec::new(),
            points: points(value),
        };
        let mut metrics: Vec<Metric> = QUANTILES.iter().map(quantile).collect();
        metrics.push(stat("sum", &|d| d.sum));
        metrics.push(stat("count", &|d| d.cnt as f64));
        metrics.push(stat("min", &|d| d.min));
        metrics.push(stat("max", &|d| d.max));
        metrics
    }
}

// `GAMMA`, `bucket_value` and `Dogsketch::quantile` are translated from
// https://github.com/DataDog/opentelemetry-mapping-go/blob/48d52eeea60d28da2e14c154a24557c4d290c6e2/pkg/quantile/config.go#L54 and
// https://github.com/DataDog/opentelemetry-mapping-go/blob/48d52eeea60d28da2e14c154a24557c4d290c6e2/pkg/quantile/sparse.go#L92
// and modified. Licensed under the Apache License Version 2.0.
// This product includes software developed at Datadog (https://www.datadoghq.com/).
// Copyright 2016-present Datadog, Inc.

/// The relative accuracy of the sketch buckets.
const EPS: f64 = 1.0 / 128.0;
const GAMMA: f64 = 1.0 + 2.0 * EPS;

/// The value of the bucket `k`.
fn bucket_value(k: i32) -> f64 {
    const MAX_KEY: i32 = (1 << 15) - 1;
    const DEFAULT_MIN: f64 = 1e-9;
    if k <= -MAX_KEY {
        return f64::NEG_INFINITY;
    }
    if k >= MAX_KEY {
        return f64::INFINITY;
    }
    if k == 0 {
        return 0.0;
    }
    if k < 0 {
        return -bucket_value(-k);
    }
    let bias = 1 - (DEFAULT_MIN.ln() / (2.0 * EPS).ln_1p()).floor() as i64;
    // Go's `math.Pow`, whose last bits differ from libm.
    metricsql::binaryop::pow(GAMMA, (i64::from(k) - bias) as f64)
}

impl Dogsketch {
    fn unmarshal_protobuf(mut src: &[u8]) -> Result<Self> {
        let mut d = Self::default();
        while !src.is_empty() {
            let f = next_field(&mut src).context("cannot read next field in Dogsketch message")?;
            match f.num {
                1 => d.ts = get(f.int64(), "timestamp")?,
                2 => d.cnt = get(f.int64(), "count")?,
                3 => d.min = get(f.double(), "min")?,
                4 => d.max = get(f.double(), "max")?,
                6 => d.sum = get(f.double(), "sum")?,
                7 => {
                    let mut k = Vec::new();
                    get(f.unpack_sint64s(&mut k), "k")?;
                    for v in k {
                        d.k.push(get(i32::try_from(v).ok(), "k")?);
                    }
                }
                8 => {
                    let mut n = Vec::new();
                    get(f.unpack_uint64s(&mut n), "n")?;
                    for v in n {
                        d.n.push(get(u32::try_from(v).ok(), "n")?);
                    }
                }
                _ => {}
            }
        }
        Ok(d)
    }

    fn quantile(&self, q: f64) -> f64 {
        if self.cnt == 0 {
            return 0.0;
        }
        if q <= 0.0 {
            return self.min;
        }
        if q >= 1.0 {
            return self.max;
        }
        if self.n.len() != self.k.len() {
            return 0.0;
        }
        let rank = (q * (self.cnt - 1) as f64).round_ties_even();
        let mut cnt = 0.0;
        for (i, (&n, &k)) in self.n.iter().zip(&self.k).enumerate() {
            cnt += f64::from(n);
            if cnt <= rank {
                continue;
            }
            let weight = (cnt - rank) / f64::from(n);
            let mut low = bucket_value(k);
            let high = low * GAMMA;
            if i == 0 {
                low = self.min;
            }
            return low * weight + high * (1.0 - weight);
        }
        self.max
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dogsketch() -> Dogsketch {
        Dogsketch {
            min: 8.0,
            max: 21.0,
            cnt: 17,
            n: vec![0, 0, 1, 0, 1, 4, 6, 1, 2, 0, 1, 0, 1],
            k: vec![0, 1472, 1473, 1479, 1480, 1503, 1504, 1512, 1513, 1514, 1515, 1531, 1532],
            ..Default::default()
        }
    }

    #[test]
    fn dogsketch_quantile() {
        let d = dogsketch();
        let f = |q: f64, want: f64| {
            let v = d.quantile(q);
            assert!((v - want).abs() <= 0.01, "quantile({q}): got {v}; want {want}");
        };
        f(0.0, 8.0);
        f(0.1, 12.91);
        f(0.5, 13.18);
        f(0.75, 14.84);
        f(0.9, 15.19);
        f(0.95, 15.55);
        f(0.99, 20.24);
        f(1.0, 21.0);
    }

    #[test]
    fn sketch_to_summary() {
        let s = Sketch {
            metric: "test_metric".into(),
            host: "host".into(),
            tags: vec!["key1:value1".into(), "key2:value2".into()],
            dogsketches: vec![dogsketch(), dogsketch()],
        };
        for m in s.to_summary() {
            assert_eq!(m.points.len(), s.dogsketches.len(), "{:?}", m.name);
        }
    }
}

#[cfg(test)]
mod pow_tests {
    /// The bits are those of Go's `math.Pow`, which differs from libm in the last ones.
    #[test]
    fn bucket_values_are_gos() {
        for (k, bits) in [
            (1, 0x3e11_1479_4260_12e9_u64),
            (1000, 0x3f75_b36a_75fa_398b),
            (1338, 0x3ff0_0000_0000_0000),
            (1500, 0x4028_a6b4_c002_faed),
            (2000, 0x40dc_00ae_a5de_1551),
            (3000, 0x4242_1137_7b6e_6a7b),
        ] {
            assert_eq!(super::bucket_value(k).to_bits(), bits, "k={k}");
        }
    }
}
