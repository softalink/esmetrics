//! Expansion of `WITH` templates inside series selectors (`parser.go`).
use std::collections::HashSet;

use anyhow::{Result, anyhow};

use crate::ast::{Expr, RollupExpr};
use crate::gostr::{quote, quote_bytes};
use crate::metric_expr::{LabelFilter, LabelFilterExpr, MetricExpr, metric_name_filter};
use crate::with::{Expander, Templates};

pub(crate) fn expand_metric_expr(x: &mut Expander, was: &Templates, t: &MetricExpr) -> Result<Expr> {
    if t.raw_filterss.is_empty() {
        // Already expanded.
        return Ok(Expr::Metric(t.clone()));
    }
    let t = expand_label_filterss(x, was, t)?;
    let metric_name = t.metric_name().to_owned();
    if metric_name.is_empty() {
        return Ok(Expr::Metric(t));
    }
    // Template names are identifiers, so they are valid UTF-8.
    let Some(wa) = std::str::from_utf8(&metric_name).ok().and_then(|name| x.get(was, name)) else {
        return Ok(Expr::Metric(t));
    };
    let e_new = x.expand_template(was, wa, None)?;
    merge_template_into_metric(&t, &metric_name, e_new)
}

/// Populates `label_filterss` out of the unexpanded filter groups of `t`.
fn expand_label_filterss(x: &mut Expander, was: &Templates, t: &MetricExpr) -> Result<MetricExpr> {
    let mut me = MetricExpr::default();

    // Find out if all or-subclauses that specify a metric name agree on one
    // NB: cannot use a guard value because metric names can be any string
    let mut common_metric_name = Vec::new();
    let mut have_common_metric = true;
    for lfes in &t.raw_filterss {
        let mut group = Group::default();
        for lfe in lfes {
            expand_label_filter(x, was, t, lfe, &mut group)?;
        }
        if have_common_metric && !group.metric_name.is_empty() {
            if common_metric_name.is_empty() {
                common_metric_name.clone_from(&group.metric_name);
            } else if common_metric_name != group.metric_name {
                have_common_metric = false;
            }
        }
        remove_duplicate_label_filters(&mut group.lfs);
        me.label_filterss.push(group.lfs);
    }
    // If all or-subclauses that specify a metric name agree on one, prepend it to clauses
    // where __name__ is missing entirely (incuding regexes and negatives)
    if have_common_metric && !common_metric_name.is_empty() {
        for lfs in &mut me.label_filterss {
            if !lfs.iter().any(|lf| lf.label == b"__name__") {
                lfs.insert(0, metric_name_filter(common_metric_name.as_slice()));
            }
        }
    }
    Ok(me)
}

/// The filters of one or-delimited group.
#[derive(Default)]
struct Group {
    lfs: Vec<LabelFilter>,
    metric_name: Vec<u8>,
}

impl Group {
    fn set_metric_name(&mut self, name: &[u8]) -> Result<()> {
        if !self.metric_name.is_empty() && self.metric_name != name {
            let (old, new) = (quote_bytes(&self.metric_name), quote_bytes(name));
            return Err(anyhow!("parse error: metric name must not be set twice: {old} or {new}"));
        }
        self.lfs.insert(0, metric_name_filter(name));
        name.clone_into(&mut self.metric_name);
        Ok(())
    }
}

fn expand_label_filter(
    x: &mut Expander,
    was: &Templates,
    t: &MetricExpr,
    lfe: &LabelFilterExpr,
    group: &mut Group,
) -> Result<()> {
    let t_string = || Expr::Metric(t.clone()).to_string();
    let Some(value) = &lfe.value else {
        // Expand lfe.label into the group.
        let Some(wa) = x.get(was, &lfe.label) else {
            // Check to see if this is a possible metric name
            // This means label name set and starts and ends with quotes
            // but value is nil
            if lfe.is_possible_metric_name {
                return group.set_metric_name(lfe.label.as_bytes());
            }
            let (label, me) = (quote(&lfe.label), quote(&t_string()));
            return Err(anyhow!("cannot find WITH template for {label} inside {me}"));
        };
        let e_new = x.expand_template(was, wa, Some(Vec::new()))?;
        let wme = match &e_new {
            Expr::Metric(wme) if wme.metric_name().is_empty() => wme,
            _ => {
                let (label, me, got) = (quote(&lfe.label), quote(&t_string()), quote(&e_new.to_string()));
                return Err(anyhow!("WITH template {label} inside {me} must be {{...}}; got {got}"));
            }
        };
        if wme.label_filterss.len() > 1 {
            let (label, me) = (quote(&lfe.label), quote(&t_string()));
            return Err(anyhow!("WITH template {label} at {me} must be {{...}} without 'or'; got {e_new}"));
        }
        group.lfs.extend(wme.label_filterss.iter().flatten().cloned());
        return Ok(());
    };
    // convert lfe to LabelFilter.
    let se = x.expand_string(was, value)?;
    let lf = lfe.to_label_filter(se.s)?;
    if lf.is_metric_name_filter() {
        group.set_metric_name(&lf.value)
    } else {
        group.lfs.push(lf);
        Ok(())
    }
}

/// Applies the template referenced by the metric name of `t`, which expanded into `e_new`.
fn merge_template_into_metric(t: &MetricExpr, metric_name: &[u8], e_new: Expr) -> Result<Expr> {
    let (re, wme): (Option<&RollupExpr>, Option<&MetricExpr>) = match &e_new {
        Expr::Rollup(re) => match &*re.expr {
            Expr::Metric(wme) => (Some(re), Some(wme)),
            _ => (Some(re), None),
        },
        Expr::Metric(wme) => (None, Some(wme)),
        _ => (None, None),
    };
    let Some(wme) = wme else {
        if t.is_only_metric_name() {
            return Ok(e_new);
        }
        let (me, got) = (quote(&Expr::Metric(t.clone()).to_string()), quote(&e_new.to_string()));
        return Err(anyhow!("cannot expand {me} to non-metric expression {got}"));
    };
    let lfss_src = &wme.label_filterss;
    let mut lfss_new = Vec::new();
    // The first filter of tail is the metric name, which is the template reference.
    let mut merge = |head: &[LabelFilter], tail: &[LabelFilter]| {
        let mut lfs: Vec<LabelFilter> = head.iter().chain(tail.iter().skip(1)).cloned().collect();
        remove_duplicate_label_filters(&mut lfs);
        lfss_new.push(lfs);
    };
    if let [src] = lfss_src.as_slice() {
        // template_name{... or ...} where template_name is an ordinary {filters} without 'or'.
        // Merge it into {filters,... or filters,...}
        for lfs in &t.label_filterss {
            merge(src, lfs);
        }
    } else {
        // template_name{filters} where template_name is {... or ...}
        if t.is_only_metric_name() {
            // {filters} is empty. Return {... or ...}
            return Ok(e_new);
        }
        let [own] = t.label_filterss.as_slice() else {
            // {filters} contain {... or ...}. It cannot be merged with {... or ...}
            let got = Expr::Metric(wme.clone());
            return Err(anyhow!("{} mustn't contain 'or' filters; got {got}", quote_bytes(metric_name)));
        };
        // {filters} doesn't contain `or`. Merge it with {... or ...} into {...,filters or ...,filters}
        for lfs in lfss_src {
            merge(lfs, own);
        }
    }
    let me = Expr::Metric(MetricExpr::new(lfss_new));
    Ok(match re {
        None => me,
        Some(re) => {
            let mut re = re.clone();
            *re.expr = me;
            Expr::Rollup(re)
        }
    })
}

fn remove_duplicate_label_filters(lfs: &mut Vec<LabelFilter>) {
    let mut seen = HashSet::with_capacity(lfs.len());
    lfs.retain(|lf| seen.insert(lf.clone()));
}
