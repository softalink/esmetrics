//! Functions over histogram buckets.
use std::collections::HashMap;

use anyhow::{Context, Result, bail};

use super::{TransformFuncArg, expect_args_num, get_int_number, get_scalar, get_string};
use crate::gocompat::sort::sort_slice;
use crate::gocompat::strconv::parse_float;
use crate::promql::aggr::Groups;
use crate::promql::binary_op::merge_non_overlapping_timeseries;
use crate::promql::timeseries::{Timeseries, marshal_metric_name_sorted, marshal_metric_tags_sorted};
use crate::storage::MetricName;

/// A bucket series with the parsed value of its `le` label.
pub(super) struct LeTimeseries {
    pub le: f64,
    pub ts: Timeseries,
}

/// Returns the parsed value of the label, unless it is missing or invalid.
fn parse_label(mn: &MetricName, name: &str) -> Option<f64> {
    let value = mn.get_tag_value(name);
    if value.is_empty() {
        return None;
    }
    parse_float(std::str::from_utf8(value).ok()?).ok()
}

struct VmrangeBucket {
    start_str: String,
    end_str: String,
    start: f64,
    end: f64,
    /// The index of the series.
    ts: usize,
}

/// Copies `src` as the zero bucket `le=le_str`.
fn copy_zero_bucket(src: &Timeseries, le_str: &str) -> Timeseries {
    let mut ts = src.clone();
    ts.values.fill(0.0);
    ts.metric_name.remove_tag("le");
    ts.metric_name.add_tag("le", le_str);
    ts
}

fn is_zero(ts: &Timeseries) -> bool {
    !ts.values.iter().any(|&v| v > 0.0)
}

/// Converts `vmrange` buckets to cumulative Prometheus `le` buckets.
pub(crate) fn vmrange_buckets_to_le(tss: Vec<Timeseries>) -> Vec<Timeseries> {
    let mut rvs = Vec::with_capacity(tss.len());

    // Group the series by all the labels except `vmrange`.
    let mut m: Groups<Vec<VmrangeBucket>> = Groups::default();
    let mut arena: Vec<Timeseries> = Vec::new();
    let mut key = Vec::new();
    for mut ts in tss {
        let vmrange = ts.metric_name.get_tag_value("vmrange");
        if vmrange.is_empty() {
            if !ts.metric_name.get_tag_value("le").is_empty() {
                // Keep Prometheus-compatible buckets.
                rvs.push(ts);
            }
            continue;
        }
        let Ok(vmrange) = std::str::from_utf8(vmrange) else { continue };
        let Some((start_str, end_str)) = vmrange.split_once("...") else { continue };
        let (Ok(start), Ok(end)) = (parse_float(start_str), parse_float(end_str)) else { continue };
        let (start_str, end_str) = (start_str.to_owned(), end_str.to_owned());
        ts.metric_name.remove_tag("le");
        ts.metric_name.remove_tag("vmrange");
        key.clear();
        marshal_metric_name_sorted(&mut key, &mut ts.metric_name);
        let i = match m.position(&key) {
            Some(i) => i,
            None => m.insert(&key, Vec::new()),
        };
        m.groups[i].push(VmrangeBucket { start_str, end_str, start, end, ts: arena.len() });
        arena.push(ts);
    }

    // Convert the `vmrange` labels of every group into `le` labels.
    for mut xss in m.groups {
        sort_slice(&mut xss, |a, b| a.end < b.end);
        // The resulting buckets as indexes of series.
        let mut buckets: Vec<usize> = Vec::with_capacity(xss.len() + 2);
        let mut prev_end = 0.0;
        let mut prev: Option<usize> = None;
        let mut uniq: HashMap<&str, usize> = HashMap::with_capacity(xss.len());
        for xs in &xss {
            if is_zero(&arena[xs.ts]) {
                // Zero buckets are merged into a single one when the next non-zero bucket
                // appears, so they don't become the previous bucket.
                continue;
            }
            if xs.start != prev_end && !uniq.contains_key(xs.start_str.as_str()) {
                // Fill the gap before this bucket with the series le=start.
                uniq.insert(&xs.start_str, xs.ts);
                let copy = copy_zero_bucket(&arena[xs.ts], &xs.start_str);
                buckets.push(arena.len());
                arena.push(copy);
            }
            arena[xs.ts].metric_name.add_tag("le", &xs.end_str);
            match uniq.get(xs.end_str.as_str()) {
                Some(&dst) => {
                    // The end of the bucket isn't unique, so merge it with the existing one.
                    let src = arena[xs.ts].clone();
                    merge_non_overlapping_timeseries(&mut arena[dst], &src);
                }
                None => {
                    buckets.push(xs.ts);
                    uniq.insert(&xs.end_str, xs.ts);
                }
            }
            prev = Some(xs.ts);
            prev_end = xs.end;
        }
        if let Some(prev) = prev
            && prev_end != f64::INFINITY
            && prev_end != f64::NEG_INFINITY
            && !is_zero(&arena[prev])
        {
            let copy = copy_zero_bucket(&arena[prev], "+Inf");
            buckets.push(arena.len());
            arena.push(copy);
        }
        let Some(&first) = buckets.first() else { continue };
        for i in 0..arena[first].values.len() {
            let mut count = 0.0;
            for &b in &buckets {
                let v = arena[b].values[i];
                if !v.is_nan() && v > 0.0 {
                    count += v;
                }
                arena[b].values[i] = count;
            }
        }
        rvs.extend(buckets.iter().map(|&b| std::mem::take(&mut arena[b])));
    }
    rvs
}

pub(super) fn transform_prometheus_buckets(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 1)?;
    Ok(vmrange_buckets_to_le(std::mem::take(&mut tfa.args[0])))
}

pub(super) fn transform_buckets_limit(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 2)?;
    let limit = get_int_number(&tfa.args[0], 0)?;
    if limit <= 0 {
        bail!("limit must be greater than 0; got {limit}");
    }
    // The first and the last buckets are preserved for better accuracy of min and max values.
    let limit = limit.max(3) as usize;
    let tss = vmrange_buckets_to_le(std::mem::take(&mut tfa.args[1]));
    let Some(points) = tss.first().map(|ts| ts.values.len()) else { return Ok(Vec::new()) };

    struct Bucket {
        le: f64,
        hits: f64,
        ts: Timeseries,
    }
    // Group the series by the metric group and all the labels except `le`.
    let mut m: Groups<Vec<Bucket>> = Groups::default();
    let mut key = Vec::new();
    let mut mn = MetricName::default();
    let n_series = tss.len();
    for ts in tss {
        let Some(le) = parse_label(&ts.metric_name, "le") else { continue };
        mn.copy_from(&ts.metric_name);
        mn.remove_tag("le");
        key.clear();
        marshal_metric_name_sorted(&mut key, &mut mn);
        let i = match m.position(&key) {
            Some(i) => i,
            None => m.insert(&key, Vec::new()),
        };
        m.groups[i].push(Bucket { le, hits: 0.0, ts });
    }

    // Remove the buckets with the smallest counters.
    let mut rvs = Vec::with_capacity(n_series);
    for mut group in m.groups {
        if group.len() <= limit {
            rvs.extend(group.into_iter().map(|x| x.ts));
            continue;
        }
        // Calculate the hits per bucket.
        sort_slice(&mut group, |a, b| a.le < b.le);
        for n in 0..points {
            let mut prev = 0.0;
            for x in &mut group {
                let value = x.ts.values[n];
                x.hits += value - prev;
                prev = value;
            }
        }

        // Remove the consecutive empty buckets at both ends for more accurate max and min.
        let is_empty = |hits: f64| !hits.is_nan() && hits.abs() < 1e-9;
        let mut l = 0;
        let mut r = group.len() - 1;
        while r - l + 1 > limit && is_empty(group[r].hits) {
            r -= 1;
        }
        while r - l + 1 > limit && is_empty(group[l].hits) {
            l += 1;
        }
        group.truncate(r + 1);
        group.drain(..l);

        while group.len() > limit {
            // Merge the pair of neighbor buckets with the fewest hits, preserving the ends.
            let mut min_idx = 1;
            let mut min_hits = group[1].hits + group[2].hits;
            for i in 0..group.len() - 3 {
                let hits = group[i + 1].hits + group[i + 2].hits;
                if hits < min_hits {
                    min_idx = i + 1;
                    min_hits = hits;
                }
            }
            group[min_idx + 1].hits += group[min_idx].hits;
            group.remove(min_idx);
        }
        rvs.extend(group.into_iter().map(|x| x.ts));
    }
    Ok(rvs)
}

/// Groups the buckets by all the labels except `le`, sorted by `le`.
fn group_le_timeseries(tss: Vec<Timeseries>) -> Vec<Vec<LeTimeseries>> {
    let mut m: Groups<Vec<LeTimeseries>> = Groups::default();
    let mut key = Vec::new();
    for mut ts in tss {
        let Some(le) = parse_label(&ts.metric_name, "le") else { continue };
        ts.metric_name.reset_metric_group();
        ts.metric_name.remove_tag("le");
        key.clear();
        marshal_metric_tags_sorted(&mut key, &mut ts.metric_name);
        let i = match m.position(&key) {
            Some(i) => i,
            None => m.insert(&key, Vec::new()),
        };
        m.groups[i].push(LeTimeseries { le, ts });
    }
    for xss in &mut m.groups {
        sort_slice(xss, |a, b| a.le < b.le);
    }
    m.groups
}

/// Makes the values of the buckets, sorted by `le`, non-decreasing at point `i`, since an upper
/// bucket includes all the lower ones.
pub(super) fn fix_broken_buckets(i: usize, xss: &mut [LeTimeseries]) {
    if xss.len() < 2 {
        return;
    }
    let mut prev = xss[0].ts.values[i];
    if prev.is_nan() {
        prev = 0.0;
        xss[0].ts.values[i] = prev;
    }
    for xs in &mut xss[1..] {
        let v = xs.ts.values[i];
        if v.is_nan() || prev > v {
            xs.ts.values[i] = prev;
        } else {
            prev = v;
        }
    }
}

/// Sums up the buckets with identical `le` values.
fn merge_same_le(xss: Vec<LeTimeseries>) -> Vec<LeTimeseries> {
    let mut dst: Vec<LeTimeseries> = Vec::with_capacity(xss.len());
    for xs in xss {
        match dst.last_mut() {
            Some(last) if last.le == xs.le => {
                for (d, &v) in last.ts.values.iter_mut().zip(&xs.ts.values) {
                    *d += v;
                }
            }
            _ => dst.push(xs),
        }
    }
    dst
}

/// The series for the lower and upper bounds, labeled with `bounds_label`.
fn bounds_series(dst: &Timeseries, bounds_label: &[u8]) -> Option<(Timeseries, Timeseries)> {
    if bounds_label.is_empty() {
        return None;
    }
    let make = |value: &str| {
        let mut ts = dst.clone();
        ts.metric_name.remove_tag(bounds_label);
        ts.metric_name.add_tag(bounds_label, value);
        ts
    };
    Some((make("lower"), make("upper")))
}

/// Runs `histogram_quantile` or `histogram_share`: `f` returns the value, lower and upper
/// bounds for point `i`. The result replaces the values of the first bucket.
fn per_group_with_bounds(
    tss: Vec<Timeseries>,
    bounds_label: &[u8],
    mut f: impl FnMut(usize, &mut [LeTimeseries]) -> (f64, f64, f64),
) -> Vec<Timeseries> {
    let mut rvs = Vec::new();
    for xss in group_le_timeseries(tss) {
        let mut xss = merge_same_le(xss);
        let mut bounds = bounds_series(&xss[0].ts, bounds_label);
        for i in 0..xss[0].ts.values.len() {
            let (v, lower, upper) = f(i, &mut xss);
            xss[0].ts.values[i] = v;
            if let Some((ts_lower, ts_upper)) = &mut bounds {
                ts_lower.values[i] = lower;
                ts_upper.values[i] = upper;
            }
        }
        rvs.push(xss.swap_remove(0).ts);
        if let Some((ts_lower, ts_upper)) = bounds {
            rvs.push(ts_lower);
            rvs.push(ts_upper);
        }
    }
    rvs
}

/// Parses the optional `boundsLabel` third arg.
fn bounds_label_arg(args: &[Vec<Timeseries>]) -> Result<Vec<u8>> {
    let Some(arg) = args.get(2) else { return Ok(Vec::new()) };
    Ok(get_string(arg, 2).context("cannot parse boundsLabel (arg #3)")?.to_vec())
}

pub(super) fn transform_histogram_share(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let n_args = tfa.args.len();
    if !(2..=3).contains(&n_args) {
        bail!("unexpected number of args; got {n_args}; want 2...3");
    }
    let les = get_scalar(&tfa.args[0], 0).context("cannot parse le")?.to_vec();
    let tss = vmrange_buckets_to_le(std::mem::take(&mut tfa.args[1]));
    let bounds_label = bounds_label_arg(&tfa.args)?;

    Ok(per_group_with_bounds(tss, &bounds_label, |i, xss| {
        let le_req = les[i];
        if le_req.is_nan() || xss.is_empty() {
            return (f64::NAN, f64::NAN, f64::NAN);
        }
        if le_req < 0.0 {
            return (0.0, 0.0, 0.0);
        }
        if le_req == f64::INFINITY {
            return (1.0, 1.0, 1.0);
        }
        fix_broken_buckets(i, xss);
        let (mut v_prev, mut le_prev) = (0.0, 0.0);
        let v_last = xss[xss.len() - 1].ts.values[i];
        for xs in xss.iter() {
            let v = xs.ts.values[i];
            let le = xs.le;
            if le_req >= le {
                v_prev = v;
                le_prev = le;
                continue;
            }
            // lePrev <= leReq < le
            let lower = v_prev / v_last;
            if le == f64::INFINITY {
                return (lower, lower, 1.0);
            }
            if le_prev == le_req {
                return (lower, lower, lower);
            }
            let upper = v / v_last;
            let q = lower + (v - v_prev) / v_last * (le_req - le_prev) / (le - le_prev);
            return (q, lower, upper);
        }
        (1.0, 1.0, 1.0)
    }))
}

/// `%f`
fn format_fixed(v: f64) -> String {
    if v.is_infinite() {
        return if v > 0.0 { "+Inf" } else { "-Inf" }.to_owned();
    }
    format!("{v:.6}")
}

/// `histogram_share(upperLe) - histogram_share(lowerLe)`, supported by PromQL.
pub(super) fn transform_histogram_fraction(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 3)?;
    let lower_les = get_scalar(&tfa.args[0], 0).context("cannot parse lower le")?.to_vec();
    let upper_les = get_scalar(&tfa.args[1], 1).context("cannot parse upper le")?.to_vec();
    if lower_les[0] >= upper_les[0] {
        bail!(
            "lower le cannot be greater than upper le; got lower le: {}, upper le: {}",
            format_fixed(lower_les[0]),
            format_fixed(upper_les[0])
        );
    }
    let tss = vmrange_buckets_to_le(std::mem::take(&mut tfa.args[2]));

    Ok(per_group_with_bounds(tss, b"", |i, xss| {
        let (lower_le, upper_le) = (lower_les[i], upper_les[i]);
        if lower_le.is_nan() || upper_le.is_nan() || xss.is_empty() {
            return (f64::NAN, f64::NAN, f64::NAN);
        }
        fix_broken_buckets(i, xss);
        let share = |le_req: f64| {
            if le_req < 0.0 {
                return 0.0;
            }
            if le_req == f64::INFINITY {
                return 1.0;
            }
            let (mut v_prev, mut le_prev) = (0.0, 0.0);
            for xs in xss.iter() {
                let v = xs.ts.values[i];
                let le = xs.le;
                if le_req >= le {
                    v_prev = v;
                    le_prev = le;
                    continue;
                }
                // lePrev <= leReq < le
                let v_last = xss[xss.len() - 1].ts.values[i];
                let lower = v_prev / v_last;
                if le == f64::INFINITY || le_prev == le_req {
                    return lower;
                }
                return lower + (v - v_prev) / v_last * (le_req - le_prev) / (le - le_prev);
            }
            1.0
        };
        let q = share(upper_le) - share(lower_le);
        (q, f64::NAN, f64::NAN)
    }))
}

/// Runs `f` over every bucket group and stores the result into the first bucket.
fn per_group(tfa: &mut TransformFuncArg, f: fn(usize, &[LeTimeseries]) -> f64) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 1)?;
    let tss = vmrange_buckets_to_le(std::mem::take(&mut tfa.args[0]));
    let mut rvs = Vec::new();
    for mut xss in group_le_timeseries(tss) {
        for i in 0..xss[0].ts.values.len() {
            let v = f(i, &xss);
            xss[0].ts.values[i] = v;
        }
        rvs.push(xss.swap_remove(0).ts);
    }
    Ok(rvs)
}

pub(super) fn transform_histogram_avg(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    per_group(tfa, avg_for_le_timeseries)
}

pub(super) fn transform_histogram_stddev(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    per_group(tfa, |i, xss| stdvar_for_le_timeseries(i, xss).sqrt())
}

pub(super) fn transform_histogram_stdvar(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    per_group(tfa, stdvar_for_le_timeseries)
}

/// The sums of `weight`, `n*weight` and `n*n*weight` over the finite buckets with middles `n`.
fn moments(i: usize, xss: &[LeTimeseries]) -> (f64, f64, f64) {
    let (mut le_prev, mut v_prev) = (0.0, 0.0);
    let (mut sum, mut sum2, mut weight_total) = (0.0, 0.0, 0.0);
    for xs in xss {
        if xs.le.is_infinite() {
            continue;
        }
        let le = xs.le;
        let n = (le + le_prev) / 2.0;
        let v = xs.ts.values[i];
        let weight = v - v_prev;
        sum += n * weight;
        sum2 += n * n * weight;
        weight_total += weight;
        le_prev = le;
        v_prev = v;
    }
    (weight_total, sum, sum2)
}

fn avg_for_le_timeseries(i: usize, xss: &[LeTimeseries]) -> f64 {
    let (weight_total, sum, _) = moments(i, xss);
    if weight_total == 0.0 {
        return f64::NAN;
    }
    sum / weight_total
}

fn stdvar_for_le_timeseries(i: usize, xss: &[LeTimeseries]) -> f64 {
    let (weight_total, sum, sum2) = moments(i, xss);
    if weight_total == 0.0 {
        return f64::NAN;
    }
    let avg = sum / weight_total;
    let avg2 = sum2 / weight_total;
    let stdvar = avg2 - avg * avg;
    // Correct a possible calculation error.
    if stdvar < 0.0 { 0.0 } else { stdvar }
}

pub(super) fn transform_histogram_quantiles(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let n_args = tfa.args.len();
    if n_args < 3 {
        bail!("unexpected number of args: {n_args}; expecting at least 3 args");
    }
    let dst_label = get_string(&tfa.args[0], 0).context("cannot obtain dstLabel")?.to_vec();
    let tss_orig = std::mem::take(&mut tfa.args[n_args - 1]);
    // Calculate the quantile for every phi separately.
    let mut rvs = Vec::new();
    for (i, phi_arg) in tfa.args[1..n_args - 1].iter().enumerate() {
        let phi = get_scalar(phi_arg, i).context("cannot parse phi")?[0];
        let phi_str = crate::gocompat::strconv::format_g(phi);
        let mut tmp = TransformFuncArg { ec: tfa.ec, fe: tfa.fe, args: vec![phi_arg.clone(), tss_orig.clone()] };
        let tss =
            transform_histogram_quantile(&mut tmp).with_context(|| format!("cannot calculate quantile {phi_str}"))?;
        for mut ts in tss {
            ts.metric_name.remove_tag(&dst_label);
            ts.metric_name.add_tag(&dst_label, &phi_str);
            rvs.push(ts);
        }
    }
    Ok(rvs)
}

pub(super) fn transform_histogram_quantile(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let n_args = tfa.args.len();
    if !(2..=3).contains(&n_args) {
        bail!("unexpected number of args; got {n_args}; want 2...3");
    }
    let phis = get_scalar(&tfa.args[0], 0).context("cannot parse phi")?.to_vec();
    let tss = vmrange_buckets_to_le(std::mem::take(&mut tfa.args[1]));
    let bounds_label = bounds_label_arg(&tfa.args)?;

    Ok(per_group_with_bounds(tss, &bounds_label, |i, xss| {
        let phi = phis[i];
        if phi.is_nan() {
            return (f64::NAN, f64::NAN, f64::NAN);
        }
        fix_broken_buckets(i, xss);
        let v_last = xss.last().map_or(0.0, |xs| xs.ts.values[i]);
        if v_last == 0.0 {
            return (f64::NAN, f64::NAN, f64::NAN);
        }
        if phi < 0.0 {
            return (f64::NEG_INFINITY, f64::NEG_INFINITY, xss[0].ts.values[i]);
        }
        if phi > 1.0 {
            return (f64::INFINITY, v_last, f64::INFINITY);
        }
        let v_req = v_last * phi;
        let (mut v_prev, mut le_prev) = (0.0, 0.0);
        for xs in xss.iter() {
            let v = xs.ts.values[i];
            let le = xs.le;
            if v <= 0.0 {
                // Skip zero buckets.
                le_prev = le;
                continue;
            }
            if v < v_req {
                v_prev = v;
                le_prev = le;
                continue;
            }
            if le.is_infinite() {
                break;
            }
            if v == v_prev {
                return (le_prev, le_prev, v);
            }
            let vv = le_prev + (le - le_prev) * (v_req - v_prev) / (v - v_prev);
            return (vv, le_prev, le);
        }
        let last_non_inf = xss.iter().rev().map(|xs| xs.le).find(|le| !le.is_infinite()).unwrap_or(f64::NAN);
        (last_non_inf, last_non_inf, f64::INFINITY)
    }))
}
