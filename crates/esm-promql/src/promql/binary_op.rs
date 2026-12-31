//! Binary operations between series (`binary_op.go`).
use std::rc::Rc;

use anyhow::{Result, bail};
use esm_runtime::panicf;
use metricsql::{BinaryOpExpr, Expr, NumberExpr, binaryop, is_binary_op_cmp};

use crate::promql::aggr::Groups;
use crate::promql::timeseries::{
    Timeseries, marshal_metric_name_sorted, remove_empty_series, sort_series_by_metric_name, string_metric_tags,
};
use crate::storage::MetricName;

/// The evaluated operands of a binary operation.
pub struct BinaryOpFuncArg<'a> {
    pub be: &'a BinaryOpExpr,
    pub left: Vec<Timeseries>,
    pub right: Vec<Timeseries>,
}

pub type BinaryOpFunc = fn(&mut BinaryOpFuncArg) -> Result<Vec<Timeseries>>;

/// Returns the implementation of the operator.
pub fn get_binary_op_func(op: &str) -> Option<BinaryOpFunc> {
    let f: BinaryOpFunc = match op.to_lowercase().as_str() {
        "+" => |bfa| arith(bfa, binaryop::plus),
        "-" => |bfa| arith(bfa, binaryop::minus),
        "*" => |bfa| arith(bfa, binaryop::mul),
        "/" => |bfa| arith(bfa, binaryop::div),
        "%" => |bfa| arith(bfa, binaryop::modulo),
        "^" => |bfa| arith(bfa, binaryop::pow),
        "atan2" => |bfa| arith(bfa, binaryop::atan2),

        "==" => eq_func,
        "!=" => neq_func,
        ">" => |bfa| cmp(bfa, binaryop::gt),
        "<" => |bfa| cmp(bfa, binaryop::lt),
        ">=" => |bfa| cmp(bfa, binaryop::gte),
        "<=" => |bfa| cmp(bfa, binaryop::lte),

        // Logical set operations.
        "and" => op_and,
        "or" => op_or,
        "unless" => op_unless,

        "if" => op_if,
        "ifnot" => op_ifnot,
        "default" => op_default,
        _ => return None,
    };
    Some(f)
}

fn is_union_func(e: &Expr) -> bool {
    matches!(e, Expr::Func(fe) if fe.name.is_empty() || fe.name.eq_ignore_ascii_case("union"))
}

fn contains_value_at(tss: &[Timeseries], v: f64, idx: usize) -> bool {
    tss.iter().any(|ts| ts.values[idx] == v)
}

/// The special case for `q == (1,2,3)` and `q != (1,2,3)`: keeps the values of `q` whose
/// presence in the set equals `keep_present`.
fn filter_by_set(bfa: &mut BinaryOpFuncArg, keep_present: bool) -> Vec<Timeseries> {
    let mut left = std::mem::take(&mut bfa.left);
    let mut right = std::mem::take(&mut bfa.right);
    if is_union_func(&bfa.be.left) {
        std::mem::swap(&mut left, &mut right);
    }
    if left.is_empty() || (keep_present && right.is_empty()) {
        return Vec::new();
    }
    for ts in &mut left {
        for (j, v) in ts.values.iter_mut().enumerate() {
            if contains_value_at(&right, *v, j) != keep_present {
                *v = f64::NAN;
            }
        }
    }
    // Series with only NaNs are kept, so `(foo op bar) default N` works as expected.
    left
}

fn eq_func(bfa: &mut BinaryOpFuncArg) -> Result<Vec<Timeseries>> {
    if !is_union_func(&bfa.be.left) && !is_union_func(&bfa.be.right) {
        return cmp(bfa, binaryop::eq);
    }
    Ok(filter_by_set(bfa, true))
}

fn neq_func(bfa: &mut BinaryOpFuncArg) -> Result<Vec<Timeseries>> {
    if !is_union_func(&bfa.be.left) && !is_union_func(&bfa.be.right) {
        return cmp(bfa, binaryop::neq);
    }
    Ok(filter_by_set(bfa, false))
}

fn cmp(bfa: &mut BinaryOpFuncArg, cf: impl Fn(f64, f64) -> bool) -> Result<Vec<Timeseries>> {
    apply(bfa, |left, right, is_bool| {
        if !is_bool {
            return if cf(left, right) { left } else { f64::NAN };
        }
        if left.is_nan() {
            return f64::NAN;
        }
        if cf(left, right) { 1.0 } else { 0.0 }
    })
}

fn arith(bfa: &mut BinaryOpFuncArg, af: impl Fn(f64, f64) -> f64) -> Result<Vec<Timeseries>> {
    apply(bfa, |left, right, _| af(left, right))
}

/// A matched pair of series. `dst` is the side which receives the result, and `other`
/// holds the values of the other side.
struct Pair {
    dst: Timeseries,
    other: Rc<Vec<f64>>,
}

#[inline]
fn apply(bfa: &mut BinaryOpFuncArg, bf: impl Fn(f64, f64, bool) -> f64) -> Result<Vec<Timeseries>> {
    let be = bfa.be;
    let mut left = std::mem::take(&mut bfa.left);
    let mut right = std::mem::take(&mut bfa.right);
    let is_cmp_op = is_binary_op_cmp(&be.op);
    if !is_cmp_op {
        // Empty series are kept for comparisons, since NaN can be an explicitly present sample
        // value. In particular, `value != NaN` is true.
        remove_empty_series(&mut left);
        remove_empty_series(&mut right);
    }
    if left.is_empty() && right.is_empty()
        || left.is_empty() && be.fill_left.is_none()
        || right.is_empty() && be.fill_right.is_none()
    {
        return Ok(Vec::new());
    }
    let (pairs, dst_is_left) = adjust_binary_op_tags(be, left, right)?;
    let is_bool = be.bool_modifier;
    let fill_left: Option<&NumberExpr> = be.fill_left.as_deref();
    let fill_right: Option<&NumberExpr> = be.fill_right.as_deref();
    // A NaN produced by a vector comparison denotes a filtered-out sample rather than an
    // explicitly present NaN. Drop it when such a result is the right side of another
    // comparison.
    let drop_nan_right = is_cmp_op && is_vector_comparison_expr(&be.right);
    let op = |a: f64, b: f64| {
        let (mut a, mut b) = (a, b);
        let left_is_nan = a.is_nan();
        let right_is_nan = b.is_nan();
        if left_is_nan && right_is_nan {
            return bf(a, b, is_bool);
        }
        if drop_nan_right && right_is_nan && fill_right.is_none() {
            return f64::NAN;
        }
        // Apply the fill value when one side, but not both, is NaN.
        if left_is_nan && let Some(fill) = fill_left {
            a = fill.n;
        }
        if right_is_nan && let Some(fill) = fill_right {
            b = fill.n;
        }
        bf(a, b, is_bool)
    };
    let mut rvs = Vec::with_capacity(pairs.len());
    for Pair { mut dst, other } in pairs {
        if dst.values.len() != other.len() {
            panicf!("BUG: len(leftValues) must match len(rightValues); got {} vs {}", dst.values.len(), other.len());
        }
        if dst_is_left {
            for (v, &b) in dst.values.iter_mut().zip(other.iter()) {
                *v = op(*v, b);
            }
        } else {
            for (v, &a) in dst.values.iter_mut().zip(other.iter()) {
                *v = op(a, *v);
            }
        }
        rvs.push(dst);
    }
    // Series with only NaNs are kept, so `(foo op bar) default N` works as expected.
    Ok(rvs)
}

/// Whether `e` is a comparison with at least one non-scalar operand.
fn is_vector_comparison_expr(e: &Expr) -> bool {
    // Unwrap `(...) offset <d>` and `(...) @ <t>`, which don't change the shape of the result.
    let e = match e {
        Expr::Rollup(re) if re.window.is_none() => &re.expr,
        e => e,
    };
    let Expr::BinaryOp(be) = e else { return false };
    is_binary_op_cmp(&be.op) && (!is_scalar_like_expr(&be.left) || !is_scalar_like_expr(&be.right))
}

/// Whether `e` always evaluates to a scalar.
fn is_scalar_like_expr(e: &Expr) -> bool {
    match e {
        Expr::Number(_) | Expr::Duration(_) => true,
        Expr::BinaryOp(be) => is_scalar_like_expr(&be.left) && is_scalar_like_expr(&be.right),
        Expr::Func(fe) => matches!(
            fe.name.to_lowercase().as_str(),
            "now" | "pi" | "scalar" | "start" | "end" | "step" | "time" | "timezone_offset"
        ),
        _ => false,
    }
}

/// Pairs every series of `dst_side` with the scalar series.
fn pair_with_scalar(be: &BinaryOpExpr, dst_side: Vec<Timeseries>, scalar: Timeseries) -> Vec<Pair> {
    let other = Rc::new(scalar.values);
    dst_side
        .into_iter()
        .map(|mut dst| {
            reset_metric_group_if_required(be, &mut dst);
            Pair { dst, other: Rc::clone(&other) }
        })
        .collect()
}

/// Matches the series of both sides. The second value tells whether `dst` is the left side.
fn adjust_binary_op_tags(
    be: &BinaryOpExpr,
    mut left: Vec<Timeseries>,
    mut right: Vec<Timeseries>,
) -> Result<(Vec<Pair>, bool)> {
    if be.group_modifier.op.is_empty() && be.join_modifier.op.is_empty() {
        if is_scalar(&left) {
            // Fast path: `scalar op vector`.
            let scalar = left.remove(0);
            return Ok((pair_with_scalar(be, right, scalar), false));
        }
        if is_scalar(&right) {
            // Fast path: `vector op scalar`.
            let scalar = right.remove(0);
            return Ok((pair_with_scalar(be, left, scalar), true));
        }
    }

    // Slow path: `vector op vector` or `a op {on|ignoring} {group_left|group_right} b`.
    let (mut m_left, mut m_right) = create_timeseries_map_by_tag_set(be, left, right);
    let join_op = be.join_modifier.op.to_lowercase();
    let mut group_op = be.group_modifier.op.to_lowercase();
    if group_op.is_empty() {
        group_op = "ignoring".to_owned();
    }
    let mut group_tags = be.group_modifier.args.clone();
    if be.keep_metric_names && group_op == "on" {
        group_tags.push("__name__".to_owned());
    }
    // Add the keys missing on the left side when fill_left()/fill() is used.
    if be.fill_left.is_some() {
        for key in &m_right.keys {
            if m_left.position(key).is_none() {
                m_left.insert(key, Vec::new());
            }
        }
    }
    let mut pairs = Vec::new();
    let dst_is_left = join_op != "group_right";
    let keys = std::mem::take(&mut m_left.keys);
    let groups = std::mem::take(&mut m_left.groups);
    for (key, mut tss_left) in keys.into_iter().zip(groups) {
        let mut tss_right = m_right.position(&key).map(|i| std::mem::take(&mut m_right.groups[i])).unwrap_or_default();
        if tss_left.is_empty() {
            if be.fill_left.is_none() {
                panicf!("BUG: unexpected empty tssLeft when FillLeft is nil");
            }
            tss_left = vec![new_fill_timeseries(be, &tss_right[0])];
        }
        if tss_right.is_empty() {
            if be.fill_right.is_none() {
                continue;
            }
            tss_right = vec![new_fill_timeseries(be, &tss_left[0])];
        }
        match join_op.as_str() {
            "group_left" => group_join("right", be, &mut pairs, tss_left, tss_right)?,
            "group_right" => group_join("left", be, &mut pairs, tss_right, tss_left)?,
            "" => {
                let mut ts_left = ensure_single_timeseries("left", be, tss_left)?;
                let ts_right = ensure_single_timeseries("right", be, tss_right)?;
                reset_metric_group_if_required(be, &mut ts_left);
                match group_op.as_str() {
                    "on" => ts_left.metric_name.remove_tags_on(&group_tags),
                    "ignoring" => ts_left.metric_name.remove_tags_ignoring(&group_tags),
                    op => panicf!("BUG: unexpected binary op modifier {:?}", op),
                }
                pairs.push(Pair { dst: ts_left, other: Rc::new(ts_right.values) });
            }
            op => panicf!("BUG: unexpected join modifier {:?}", op),
        }
    }
    Ok((pairs, dst_is_left))
}

/// A NaN series for the `fill_left()`/`fill_right()`/`fill()` modifiers. The NaNs are replaced
/// by the fill value later.
fn new_fill_timeseries(be: &BinaryOpExpr, src: &Timeseries) -> Timeseries {
    let mut ts = src.clone();
    if !be.keep_metric_names {
        ts.metric_name.reset_metric_group();
    }
    let group_tags = &be.group_modifier.args;
    if be.group_modifier.op.eq_ignore_ascii_case("on") {
        ts.metric_name.remove_tags_on(group_tags);
    } else {
        ts.metric_name.remove_tags_ignoring(group_tags);
    }
    ts.values.fill(f64::NAN);
    ts
}

/// Merges `tss` into a single series.
fn ensure_single_timeseries(side: &str, be: &BinaryOpExpr, mut tss: Vec<Timeseries>) -> Result<Timeseries> {
    if tss.is_empty() {
        panicf!("BUG: tss must contain at least one value");
    }
    let mut first = tss.remove(0);
    while let Some(mut last) = tss.pop() {
        if !merge_non_overlapping_timeseries(&mut first, &last) {
            let mut modifier = String::new();
            be.group_modifier.append_string(&mut modifier);
            bail!(
                "duplicate time series on the {side} side of {} {modifier}: {} and {}",
                be.op,
                string_metric_tags(&mut first.metric_name),
                string_metric_tags(&mut last.metric_name)
            );
        }
    }
    Ok(first)
}

/// Matches every series of the "many" side with a series of the "one" side.
fn group_join(
    single_side: &str,
    be: &BinaryOpExpr,
    pairs: &mut Vec<Pair>,
    many: Vec<Timeseries>,
    mut one: Vec<Timeseries>,
) -> Result<()> {
    let join_tags = &be.join_modifier.args;
    let skip_tags: &[String] =
        if be.group_modifier.op.eq_ignore_ascii_case("on") { &be.group_modifier.args } else { &[] };
    let prefix: &[u8] = be.join_modifier_prefix.as_ref().map_or(&[], |p| &p.s);
    if one.len() == 1 {
        // Easy case: there is only a single matching series.
        let single = one.remove(0);
        let other = Rc::new(single.values);
        for mut ts in many {
            reset_metric_group_if_required(be, &mut ts);
            ts.metric_name.set_tags(join_tags, prefix, skip_tags, &single.metric_name);
            pairs.push(Pair { dst: ts, other: Rc::clone(&other) });
        }
        return Ok(());
    }
    // Hard case: verify that adding the tags of the multiple matching series doesn't produce
    // duplicate metric names.
    let mut key = Vec::new();
    for mut ts in many {
        reset_metric_group_if_required(be, &mut ts);
        let mut m: Groups<(Timeseries, Timeseries)> = Groups::default();
        for right in &one {
            let mut copy = ts.clone();
            copy.metric_name.set_tags(join_tags, prefix, skip_tags, &right.metric_name);
            key.clear();
            marshal_metric_name_sorted(&mut key, &mut copy.metric_name);
            let Some(i) = m.position(&key) else {
                m.insert(&key, (copy, right.clone()));
                continue;
            };
            // Try merging the previous match with this one if they don't overlap.
            let mut tmp = m.groups[i].1.clone();
            if !merge_non_overlapping_timeseries(&mut tmp, right) {
                let (mut group, mut join) = (String::new(), String::new());
                be.group_modifier.append_string(&mut group);
                be.join_modifier.append_string(&mut join);
                let mut right_name: MetricName = right.metric_name.clone();
                bail!(
                    "duplicate time series on the {single_side} side of `{} {group} {join}`: {} and {}",
                    be.op,
                    string_metric_tags(&mut tmp.metric_name),
                    string_metric_tags(&mut right_name)
                );
            }
            m.groups[i].1 = tmp;
        }
        pairs.extend(m.groups.into_iter().map(|(dst, right)| Pair { dst, other: Rc::new(right.values) }));
    }
    Ok(())
}

/// Copies the values of `src` into `dst` unless the series overlap.
pub(crate) fn merge_non_overlapping_timeseries(dst: &mut Timeseries, src: &Timeseries) -> bool {
    let n = src.values.len();
    let dst_len = dst.values.len();
    let dst_values = &mut dst.values[..n];
    let mut overlaps = 0;
    for (&v, &d) in src.values.iter().zip(dst_values.iter()) {
        if !v.is_nan() && !d.is_nan() {
            overlaps += 1;
        }
    }
    // Up to two overlapping points are allowed, since the staleness algorithm can add a few
    // points at the end of series.
    if overlaps > 2 {
        return false;
    }
    // Don't merge series with too few points, which happens in instant queries.
    if n <= 2 && dst_len <= 2 {
        return false;
    }
    for (&v, d) in src.values.iter().zip(dst_values) {
        if !v.is_nan() {
            *d = v;
        }
    }
    true
}

fn reset_metric_group_if_required(be: &BinaryOpExpr, ts: &mut Timeseries) {
    if is_binary_op_cmp(&be.op) && !be.bool_modifier {
        // Non-boolean comparisons keep the metric group like Prometheus does.
        return;
    }
    if be.keep_metric_names {
        return;
    }
    ts.metric_name.reset_metric_group();
}

type TagSetMap = Groups<Vec<Timeseries>>;

fn create_timeseries_map_by_tag_set(
    be: &BinaryOpExpr,
    left: Vec<Timeseries>,
    right: Vec<Timeseries>,
) -> (TagSetMap, TagSetMap) {
    let group_tags = &be.group_modifier.args;
    let group_op = be.group_modifier.op.to_lowercase();
    let mut key = Vec::new();
    let mut mn = MetricName::default();
    let mut tags_map = |arg: Vec<Timeseries>| {
        let mut m = TagSetMap::default();
        for ts in arg {
            mn.copy_from(&ts.metric_name);
            if !be.keep_metric_names {
                mn.reset_metric_group();
            }
            match group_op.as_str() {
                "on" => mn.remove_tags_on(group_tags),
                "ignoring" | "" => mn.remove_tags_ignoring(group_tags),
                op => panicf!("BUG: unexpected binary op modifier {:?}", op),
            }
            key.clear();
            marshal_metric_name_sorted(&mut key, &mut mn);
            let i = match m.position(&key) {
                Some(i) => i,
                None => m.insert(&key, Vec::new()),
            };
            m.groups[i].push(ts);
        }
        m
    };
    (tags_map(left), tags_map(right))
}

pub(crate) fn is_scalar(arg: &[Timeseries]) -> bool {
    arg.len() == 1 && arg[0].metric_name.metric_group.is_empty() && arg[0].metric_name.tags.is_empty()
}

/// The series of `m` matching `key`; a lone scalar matches every key.
fn series_by_key<'a>(m: &'a TagSetMap, key: &[u8]) -> Option<&'a [Timeseries]> {
    if let Some(i) = m.position(key) {
        return Some(&m.groups[i]);
    }
    match m.groups.as_slice() {
        [tss] if is_scalar(tss) => Some(tss),
        _ => None,
    }
}

/// Sets NaN at the points of the left series where the presence of a right value
/// differs from `keep_if_right_has_value`, and removes the emptied series.
fn mask_left(tss_left: &mut Vec<Timeseries>, tss_right: &[Timeseries], keep_if_right_has_value: bool) {
    for ts in tss_left.iter_mut() {
        for (i, v) in ts.values.iter_mut().enumerate() {
            let has_value = tss_right.iter().any(|r| !r.values[i].is_nan());
            if has_value != keep_if_right_has_value {
                *v = f64::NAN;
            }
        }
    }
    remove_empty_series(tss_left);
}

/// Groups both sides of a set operation by tag set.
fn operand_maps(bfa: &mut BinaryOpFuncArg) -> (TagSetMap, TagSetMap) {
    let (left, right) = (std::mem::take(&mut bfa.left), std::mem::take(&mut bfa.right));
    create_timeseries_map_by_tag_set(bfa.be, left, right)
}

fn op_if(bfa: &mut BinaryOpFuncArg) -> Result<Vec<Timeseries>> {
    let (m_left, m_right) = operand_maps(bfa);
    let mut rvs = Vec::new();
    for (key, mut tss_left) in m_left.keys.into_iter().zip(m_left.groups) {
        let Some(tss_right) = series_by_key(&m_right, &key) else { continue };
        mask_left(&mut tss_left, tss_right, true);
        rvs.append(&mut tss_left);
    }
    Ok(rvs)
}

fn op_and(bfa: &mut BinaryOpFuncArg) -> Result<Vec<Timeseries>> {
    let (mut m_left, m_right) = operand_maps(bfa);
    let mut rvs = Vec::new();
    for (key, tss_right) in m_right.keys.iter().zip(&m_right.groups) {
        let Some(i) = m_left.position(key) else { continue };
        let mut tss_left = std::mem::take(&mut m_left.groups[i]);
        mask_left(&mut tss_left, tss_right, true);
        rvs.append(&mut tss_left);
    }
    Ok(rvs)
}

fn op_default(bfa: &mut BinaryOpFuncArg) -> Result<Vec<Timeseries>> {
    let (m_left, m_right) = operand_maps(bfa);
    if m_left.len() == 0 {
        return Ok(m_right.groups.into_iter().flatten().collect());
    }
    let mut rvs = Vec::new();
    for (key, mut tss_left) in m_left.keys.into_iter().zip(m_left.groups) {
        if let Some(tss_right) = series_by_key(&m_right, &key) {
            fill_left_nans_with_right_values(&mut tss_left, tss_right);
        }
        rvs.append(&mut tss_left);
    }
    Ok(rvs)
}

fn op_or(bfa: &mut BinaryOpFuncArg) -> Result<Vec<Timeseries>> {
    let (mut m_left, m_right) = operand_maps(bfa);
    for tss in &mut m_left.groups {
        remove_empty_series(tss);
    }

    let mut right_rvs = Vec::new();
    for (key, mut tss_right) in m_right.keys.into_iter().zip(m_right.groups) {
        if let Some(i) = m_left.position(&key) {
            fill_left_nans_with_right_values_or_merge(&mut m_left.groups[i], &mut tss_right);
            // tssRight might be filled with NaNs after the merge.
            remove_empty_series(&mut tss_right);
        }
        right_rvs.append(&mut tss_right);
    }

    let mut rvs: Vec<Timeseries> = m_left.groups.into_iter().flatten().collect();
    // Sort the left series and then the added right ones by metric name as Prometheus does.
    sort_series_by_metric_name(&mut rvs);
    sort_series_by_metric_name(&mut right_rvs);
    rvs.append(&mut right_rvs);
    Ok(rvs)
}

/// Fills the gaps in the left series with values from the right ones as Prometheus does.
fn fill_left_nans_with_right_values(tss_left: &mut [Timeseries], tss_right: &[Timeseries]) {
    for ts in tss_left {
        for (i, v) in ts.values.iter_mut().enumerate() {
            if !v.is_nan() {
                continue;
            }
            if let Some(r) = tss_right.iter().map(|r| r.values[i]).find(|r| !r.is_nan()) {
                *v = r;
            }
        }
    }
}

/// Fills the gaps in the left series with values from the right series with the same labels,
/// and sets NaN in the right series where the left ones have values or were filled.
fn fill_left_nans_with_right_values_or_merge(tss_left: &mut [Timeseries], tss_right: &mut [Timeseries]) {
    if is_scalar(tss_right) {
        // A scalar can be merged only with a scalar. The typical case is
        // `metric_selector or on() vector(0)`.
        let can_be_merged = is_scalar(tss_left);
        let values_right = &mut tss_right[0].values;
        for ts in tss_left {
            for (i, v) in ts.values.iter_mut().enumerate() {
                let left_is_nan = v.is_nan();
                if left_is_nan && can_be_merged {
                    *v = values_right[i];
                }
                if !left_is_nan || can_be_merged {
                    values_right[i] = f64::NAN;
                }
            }
        }
        return;
    }
    if tss_left.is_empty() {
        return;
    }
    let names_right: Vec<Vec<u8>> = tss_right
        .iter_mut()
        .map(|ts| {
            let mut name = Vec::new();
            marshal_metric_name_sorted(&mut name, &mut ts.metric_name);
            name
        })
        .collect();
    let mut name_left = Vec::new();
    let mut can_merge = vec![false; tss_right.len()];
    for ts in tss_left {
        name_left.clear();
        marshal_metric_name_sorted(&mut name_left, &mut ts.metric_name);
        for (c, name) in can_merge.iter_mut().zip(&names_right) {
            *c = *name == name_left;
        }
        for (i, v) in ts.values.iter_mut().enumerate() {
            let left_is_nan = v.is_nan();
            for (right, &can_be_merged) in tss_right.iter_mut().zip(&can_merge) {
                if left_is_nan && can_be_merged {
                    *v = right.values[i];
                }
                if !left_is_nan || can_be_merged {
                    right.values[i] = f64::NAN;
                }
            }
        }
    }
}

fn keep_left_without_right(bfa: &mut BinaryOpFuncArg, scalar_matches: bool) -> Vec<Timeseries> {
    let (m_left, m_right) = operand_maps(bfa);
    let mut rvs = Vec::new();
    for (key, mut tss_left) in m_left.keys.into_iter().zip(m_left.groups) {
        let tss_right = if scalar_matches {
            series_by_key(&m_right, &key)
        } else {
            m_right.position(&key).map(|i| m_right.groups[i].as_slice())
        };
        if let Some(tss_right) = tss_right {
            mask_left(&mut tss_left, tss_right, false);
        }
        rvs.append(&mut tss_left);
    }
    rvs
}

fn op_ifnot(bfa: &mut BinaryOpFuncArg) -> Result<Vec<Timeseries>> {
    Ok(keep_left_without_right(bfa, true))
}

fn op_unless(bfa: &mut BinaryOpFuncArg) -> Result<Vec<Timeseries>> {
    Ok(keep_left_without_right(bfa, false))
}
