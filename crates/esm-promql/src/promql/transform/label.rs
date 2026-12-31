//! Label manipulation functions.
use std::borrow::Cow;
use std::collections::HashMap;

use anyhow::{Context, Result, bail};
use metricsql::{Regexp, compile_regexp, compile_regexp_anchored};

use super::{TransformFuncArg, expect_args_num, get_int_number, get_string};
use crate::gocompat::strconv::parse_float;
use crate::promql::timeseries::Timeseries;
use crate::storage::MetricName;

/// Returns the value of the label, adding an empty one if it is missing.
fn get_dst_value<'a>(mn: &'a mut MetricName, label: &[u8]) -> &'a mut Vec<u8> {
    if label == b"__name__" {
        return &mut mn.metric_group;
    }
    let i = match mn.tags.iter().position(|t| t.key == label) {
        Some(i) => i,
        None => {
            mn.add_tag(label, b"");
            mn.tags.len() - 1
        }
    };
    &mut mn.tags[i].value
}

/// Sets the label, or removes it if the value is empty.
fn set_or_remove(mn: &mut MetricName, label: &[u8], value: &[u8]) {
    let dst = get_dst_value(mn, label);
    dst.clear();
    dst.extend_from_slice(value);
    if value.is_empty() {
        mn.remove_tag(label);
    }
}

/// Requires at least `n` args.
fn expect_min_args(tfa: &TransformFuncArg, n: usize) -> Result<()> {
    if tfa.args.len() < n {
        bail!("not enough args; got {}; want at least {n}", tfa.args.len());
    }
    Ok(())
}

/// The string args starting at `from`.
fn string_args(tfa: &TransformFuncArg, from: usize) -> Result<Vec<Vec<u8>>> {
    (from..tfa.args.len()).map(|i| get_string(&tfa.args[i], i).map(<[u8]>::to_vec)).collect()
}

/// The pairs of string args.
type StringPairs = Vec<(Vec<u8>, Vec<u8>)>;

fn string_pairs(args: &[Vec<Timeseries>]) -> Result<StringPairs> {
    if args.len() % 2 != 0 {
        bail!("the number of string args must be even; got {}", args.len());
    }
    args.chunks(2)
        .enumerate()
        .map(|(i, kv)| Ok((get_string(&kv[0], 2 * i)?.to_vec(), get_string(&kv[1], 2 * i + 1)?.to_vec())))
        .collect()
}

fn lossy(args: Vec<Vec<u8>>) -> Vec<String> {
    args.iter().map(|a| String::from_utf8_lossy(a).into_owned()).collect()
}

pub(super) fn transform_label_keep(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_min_args(tfa, 1)?;
    let labels = lossy(string_args(tfa, 1)?);
    let mut rvs = std::mem::take(&mut tfa.args[0]);
    for ts in &mut rvs {
        ts.metric_name.remove_tags_on(&labels);
    }
    Ok(rvs)
}

pub(super) fn transform_label_del(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_min_args(tfa, 1)?;
    let labels = lossy(string_args(tfa, 1)?);
    let mut rvs = std::mem::take(&mut tfa.args[0]);
    for ts in &mut rvs {
        ts.metric_name.remove_tags_ignoring(&labels);
    }
    Ok(rvs)
}

pub(super) fn transform_label_set(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_min_args(tfa, 1)?;
    let pairs = string_pairs(&tfa.args[1..])?;
    let mut rvs = std::mem::take(&mut tfa.args[0]);
    for ts in &mut rvs {
        for (label, value) in &pairs {
            set_or_remove(&mut ts.metric_name, label, value);
        }
    }
    Ok(rvs)
}

/// `label_uppercase` and `label_lowercase`.
pub(super) fn label_value_func(tfa: &mut TransformFuncArg, f: fn(&[u8]) -> Vec<u8>) -> Result<Vec<Timeseries>> {
    expect_min_args(tfa, 2)?;
    let labels = string_args(tfa, 1)?;
    let mut rvs = std::mem::take(&mut tfa.args[0]);
    for ts in &mut rvs {
        for label in &labels {
            let value = f(get_dst_value(&mut ts.metric_name, label));
            set_or_remove(&mut ts.metric_name, label, &value);
        }
    }
    Ok(rvs)
}

pub(super) fn transform_label_map(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_min_args(tfa, 2)?;
    let label = get_string(&tfa.args[1], 1).context("cannot read label name")?.to_vec();
    let m: HashMap<Vec<u8>, Vec<u8>> = string_pairs(&tfa.args[2..])?.into_iter().collect();
    let mut rvs = std::mem::take(&mut tfa.args[0]);
    for ts in &mut rvs {
        let dst = get_dst_value(&mut ts.metric_name, &label);
        if let Some(value) = m.get(dst.as_slice()) {
            dst.clone_from(value);
        }
        if dst.is_empty() {
            ts.metric_name.remove_tag(&label);
        }
    }
    Ok(rvs)
}

pub(super) fn transform_drop_common_labels(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_min_args(tfa, 1)?;
    let mut rvs: Vec<Timeseries> = std::mem::take(&mut tfa.args).into_iter().flatten().collect();
    let mut counts: HashMap<(&[u8], &[u8]), usize> = HashMap::new();
    for ts in &rvs {
        *counts.entry((b"__name__", &ts.metric_name.metric_group)).or_default() += 1;
        for tag in &ts.metric_name.tags {
            *counts.entry((&tag.key, &tag.value)).or_default() += 1;
        }
    }
    let common: Vec<Vec<u8>> =
        counts.into_iter().filter(|&(_, n)| n == rvs.len()).map(|((name, _), _)| name.to_vec()).collect();
    for name in &common {
        for ts in &mut rvs {
            ts.metric_name.remove_tag(name);
        }
    }
    Ok(rvs)
}

/// `label_copy` and `label_move`.
pub(super) fn label_copy_ext(tfa: &mut TransformFuncArg, remove_src: bool) -> Result<Vec<Timeseries>> {
    expect_min_args(tfa, 1)?;
    let pairs = string_pairs(&tfa.args[1..])?;
    let mut rvs = std::mem::take(&mut tfa.args[0]);
    for ts in &mut rvs {
        let mn = &mut ts.metric_name;
        for (src, dst) in &pairs {
            let value = mn.get_tag_value(src).to_vec();
            if value.is_empty() {
                // The destination label isn't removed if the source one doesn't exist.
                continue;
            }
            *get_dst_value(mn, dst) = value;
            if remove_src && src != dst {
                mn.remove_tag(src);
            }
        }
    }
    Ok(rvs)
}

pub(super) fn transform_label_join(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_min_args(tfa, 3)?;
    let dst_label = get_string(&tfa.args[1], 1)?.to_vec();
    let separator = get_string(&tfa.args[2], 2)?.to_vec();
    let src_labels = string_args(tfa, 3)?;
    let mut rvs = std::mem::take(&mut tfa.args[0]);
    for ts in &mut rvs {
        let mn = &mut ts.metric_name;
        get_dst_value(mn, &dst_label);
        let mut b = Vec::new();
        for (j, src) in src_labels.iter().enumerate() {
            if j > 0 {
                b.extend_from_slice(&separator);
            }
            b.extend_from_slice(mn.get_tag_value(src));
        }
        set_or_remove(mn, &dst_label, &b);
    }
    Ok(rvs)
}

/// The string Go's regexp sees, where every invalid byte is one U+FFFD, and the position in
/// `src` of every byte of it.
fn go_str(src: &[u8]) -> (Cow<'_, str>, Vec<usize>) {
    if let Ok(s) = std::str::from_utf8(src) {
        return (Cow::Borrowed(s), Vec::new());
    }
    let mut s = String::new();
    let mut offsets = Vec::new();
    let mut pos = 0;
    for chunk in src.utf8_chunks() {
        s.push_str(chunk.valid());
        offsets.extend(pos..pos + chunk.valid().len());
        pos += chunk.valid().len();
        for _ in chunk.invalid() {
            s.push('\u{fffd}');
            offsets.extend([pos; 3]);
            pos += 1;
        }
    }
    offsets.push(pos);
    (Cow::Owned(s), offsets)
}

/// Appends the expansion of Go's replacement template.
fn expand(dst: &mut Vec<u8>, mut template: &str, group: impl Fn(&mut Vec<u8>, Option<usize>, &str)) {
    while let Some((before, after)) = template.split_once('$') {
        dst.extend_from_slice(before.as_bytes());
        if let Some(rest) = after.strip_prefix('$') {
            dst.push(b'$');
            template = rest;
            continue;
        }
        let (body, braced) = match after.strip_prefix('{') {
            Some(body) => (body, true),
            None => (after, false),
        };
        let len = body.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(body.len());
        let name = &body[..len];
        let mut rest = &body[len..];
        let closed = !braced || rest.starts_with('}');
        if name.is_empty() || !closed {
            // A malformed reference is a literal `$`.
            dst.push(b'$');
            template = after;
            continue;
        }
        if braced {
            rest = &rest[1..];
        }
        let is_number = name.len() < 9 && name.bytes().all(|c| c.is_ascii_digit());
        let index = (is_number && (name.len() == 1 || !name.starts_with('0'))).then(|| name.parse().ok()).flatten();
        group(dst, index, name);
        template = rest;
    }
    dst.extend_from_slice(template.as_bytes());
}

/// `Regexp.ReplaceAll`, returning `None` if there is no match.
fn replace_all(re: &Regexp, src: &[u8], replacement: &str) -> Option<Vec<u8>> {
    let (s, offsets) = go_str(src);
    let pos = |i: usize| offsets.get(i).copied().unwrap_or(i);
    if !re.is_match(&s) {
        return None;
    }
    let mut dst = Vec::new();
    let mut last = 0;
    for caps in re.captures_iter(&s) {
        let Some(m) = caps.get(0) else { continue };
        dst.extend_from_slice(&src[pos(last)..pos(m.start())]);
        expand(&mut dst, replacement, |dst, index, name| {
            let group = match index {
                Some(i) => caps.get(i),
                None => caps.name(name),
            };
            if let Some(g) = group {
                dst.extend_from_slice(&src[pos(g.start())..pos(g.end())]);
            }
        });
        last = m.end();
    }
    dst.extend_from_slice(&src[pos(last)..]);
    Some(dst)
}

fn label_replace(mut tss: Vec<Timeseries>, src: &[u8], re: &Regexp, dst: &[u8], replacement: &str) -> Vec<Timeseries> {
    for ts in &mut tss {
        let mn = &mut ts.metric_name;
        if let Some(value) = replace_all(re, mn.get_tag_value(src), replacement) {
            set_or_remove(mn, dst, &value);
        }
    }
    tss
}

fn string_arg(tfa: &TransformFuncArg, i: usize) -> Result<String> {
    Ok(String::from_utf8_lossy(get_string(&tfa.args[i], i)?).into_owned())
}

fn quote(s: &str) -> String {
    esm_runtime::gofmt::quote(s)
}

pub(super) fn transform_label_transform(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 4)?;
    let label = get_string(&tfa.args[1], 1)?.to_vec();
    let regex = string_arg(tfa, 2)?;
    let replacement = string_arg(tfa, 3)?;
    let re = compile_regexp(&regex).with_context(|| format!("cannot compile regex {}", quote(&regex)))?;
    Ok(label_replace(std::mem::take(&mut tfa.args[0]), &label, &re, &label, &replacement))
}

pub(super) fn transform_label_replace(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 5)?;
    let dst_label = get_string(&tfa.args[1], 1)?.to_vec();
    let replacement = string_arg(tfa, 2)?;
    let src_label = get_string(&tfa.args[3], 3)?.to_vec();
    let regex = string_arg(tfa, 4)?;
    let re = compile_regexp_anchored(&regex).with_context(|| format!("cannot compile regex {}", quote(&regex)))?;
    Ok(label_replace(std::mem::take(&mut tfa.args[0]), &src_label, &re, &dst_label, &replacement))
}

pub(super) fn transform_labels_equal(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    if tfa.args.len() < 3 {
        bail!("unexpected number of args; got {}; want at least 3", tfa.args.len());
    }
    let labels = string_args(tfa, 1).context("cannot get label name")?;
    let mut rvs = std::mem::take(&mut tfa.args[0]);
    rvs.retain(|ts| {
        let mn = &ts.metric_name;
        labels.windows(2).all(|w| mn.get_tag_value(&w[0]) == mn.get_tag_value(&w[1]))
    });
    Ok(rvs)
}

pub(super) fn transform_label_value(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 2)?;
    let label = get_string(&tfa.args[1], 1).context("cannot get label name")?.to_vec();
    let mut rvs = std::mem::take(&mut tfa.args[0]);
    for ts in &mut rvs {
        ts.metric_name.reset_metric_group();
        let value = std::str::from_utf8(ts.metric_name.get_tag_value(&label)).ok();
        let v = value.and_then(|s| parse_float(s).ok()).unwrap_or(f64::NAN);
        for orig in &mut ts.values {
            if !orig.is_nan() {
                *orig = v;
            }
        }
    }
    // Series with only NaN values are kept, so `label_value(q, "label") default 123` works.
    Ok(rvs)
}

/// `label_match` (`keep_matching`) and `label_mismatch`.
pub(super) fn label_match(tfa: &mut TransformFuncArg, keep_matching: bool) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 3)?;
    let label = get_string(&tfa.args[1], 1).context("cannot get label name")?.to_vec();
    let label_re = String::from_utf8_lossy(get_string(&tfa.args[2], 2).context("cannot get regexp")?).into_owned();
    let re =
        compile_regexp_anchored(&label_re).with_context(|| format!("cannot compile regexp {}", quote(&label_re)))?;
    let mut rvs = std::mem::take(&mut tfa.args[0]);
    rvs.retain(|ts| re.is_match(&go_str(ts.metric_name.get_tag_value(&label)).0) == keep_matching);
    Ok(rvs)
}

pub(super) fn transform_label_graphite_group(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let n_args = tfa.args.len();
    if n_args < 2 {
        bail!("unexpected number of args: {n_args}; want at least 2 args");
    }
    let group_ids = (1..n_args)
        .map(|i| get_int_number(&tfa.args[i], i).with_context(|| format!("cannot get group name from arg #{}", i + 1)))
        .collect::<Result<Vec<i64>>>()?;
    let mut tss = std::mem::take(&mut tfa.args[0]);
    for ts in &mut tss {
        let groups: Vec<&[u8]> = ts.metric_name.metric_group.split(|&c| c == b'.').collect();
        let mut name = Vec::new();
        for (j, &id) in group_ids.iter().enumerate() {
            if j > 0 {
                name.push(b'.');
            }
            if let Some(group) = usize::try_from(id).ok().and_then(|id| groups.get(id)) {
                name.extend_from_slice(group);
            }
        }
        ts.metric_name.metric_group = name;
    }
    Ok(tss)
}
