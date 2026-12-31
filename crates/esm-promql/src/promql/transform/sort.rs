//! `sort` functions.
use anyhow::{Context, Result, bail};

use super::{TransformFuncArg, expect_args_num, get_string};
use crate::gocompat::sort::{sort_slice, stable};
use crate::gocompat::strconv::parse_float;
use crate::promql::timeseries::Timeseries;

pub(super) fn transform_sort(tfa: &mut TransformFuncArg, is_desc: bool) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 1)?;
    let mut rvs = std::mem::take(&mut tfa.args[0]);
    sort_slice(&mut rvs, |a, b| {
        let (a, b) = (&a.values, &b.values);
        // Compare by the last differing points.
        let mut n = a.len();
        while n > 0 {
            let i = n - 1;
            if !a[i].is_nan() {
                if b[i].is_nan() {
                    return false;
                }
                if a[i] != b[i] {
                    break;
                }
            } else if !b[i].is_nan() {
                return true;
            }
            n -= 1;
        }
        let Some(i) = n.checked_sub(1) else { return false };
        if is_desc { b[i] < a[i] } else { a[i] < b[i] }
    });
    Ok(rvs)
}

/// Returns the label names and the series to sort by them.
fn sort_args(tfa: &mut TransformFuncArg, arg_num_of: fn(usize) -> usize) -> Result<(Vec<Vec<u8>>, Vec<Timeseries>)> {
    if tfa.args.len() < 2 {
        bail!("expecting at least 2 args; got {} args", tfa.args.len());
    }
    let labels = tfa.args[1..]
        .iter()
        .enumerate()
        .map(|(i, arg)| {
            get_string(arg, arg_num_of(i))
                .map(<[u8]>::to_vec)
                .with_context(|| format!("cannot parse label #{} for sorting", i + 1))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok((labels, std::mem::take(&mut tfa.args[0])))
}

/// Sorts the series by the given labels, ordering different label values with `less`.
fn sort_by_labels(rvs: &mut [Timeseries], labels: &[Vec<u8>], is_desc: bool, less: fn(&[u8], &[u8]) -> bool) {
    stable(rvs, |x, y| {
        for label in labels {
            let a = x.metric_name.get_tag_value(label);
            let b = y.metric_name.get_tag_value(label);
            if a == b {
                continue;
            }
            return if is_desc { less(b, a) } else { less(a, b) };
        }
        false
    });
}

pub(super) fn sort_by_label(tfa: &mut TransformFuncArg, is_desc: bool) -> Result<Vec<Timeseries>> {
    // Go reports arg #2 in the errors for every label.
    let (labels, mut rvs) = sort_args(tfa, |_| 1)?;
    sort_by_labels(&mut rvs, &labels, is_desc, |a, b| a < b);
    Ok(rvs)
}

pub(super) fn numeric_sort(tfa: &mut TransformFuncArg, is_desc: bool) -> Result<Vec<Timeseries>> {
    let (labels, mut rvs) = sort_args(tfa, |i| i + 1)?;
    sort_by_labels(&mut rvs, &labels, is_desc, numeric_less);
    Ok(rvs)
}

/// Compares strings, ordering the embedded numbers by value.
pub(super) fn numeric_less(mut a: &[u8], mut b: &[u8]) -> bool {
    loop {
        if b.is_empty() {
            return false;
        }
        if a.is_empty() {
            return true;
        }
        let a_num = num_prefix(a);
        let b_num = num_prefix(b);
        a = &a[a_num.len()..];
        b = &b[b_num.len()..];
        if !a_num.is_empty() || !b_num.is_empty() {
            if a_num.is_empty() {
                return false;
            }
            if b_num.is_empty() {
                return true;
            }
            let x = parse_num(a_num);
            let y = parse_num(b_num);
            if x != y {
                return x < y;
            }
        }
        let a_text = non_num_prefix(a);
        let b_text = non_num_prefix(b);
        a = &a[a_text.len()..];
        b = &b[b_text.len()..];
        if a_text != b_text {
            return a_text < b_text;
        }
    }
}

/// The leading decimal number with an optional sign and fraction.
pub(super) fn num_prefix(s: &[u8]) -> &[u8] {
    let mut i = usize::from(matches!(s.first(), Some(b'-' | b'+')));
    let mut has_num = false;
    let mut has_dot = false;
    while i < s.len() {
        if !s[i].is_ascii_digit() {
            if !has_dot && s[i] == b'.' {
                has_dot = true;
                i += 1;
                continue;
            }
            return if has_num { &s[..i] } else { b"" };
        }
        has_num = true;
        i += 1;
    }
    if has_num { s } else { b"" }
}

fn non_num_prefix(s: &[u8]) -> &[u8] {
    let n = s.iter().position(u8::is_ascii_digit).unwrap_or(s.len());
    &s[..n]
}

/// Parses the result of [`num_prefix`]; too large numbers are infinite.
fn parse_num(s: &[u8]) -> f64 {
    match std::str::from_utf8(s).map(parse_float) {
        Ok(Ok(v) | Err(Some(v))) => v,
        _ => esm_runtime::panicf!("BUG: unexpected error when parsing the number {:?}", s),
    }
}
