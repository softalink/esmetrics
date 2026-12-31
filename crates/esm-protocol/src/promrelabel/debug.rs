//! The relabeling debug responses: the JSON format of `debug.qtpl`. `esm-promscrape` renders
//! the HTML format from it.
use std::collections::BTreeSet;

use anyhow::{Context, Result, bail};
use esm_util::stringsutil::json_string;

use super::{DebugStep, ParsedConfigs, finalize_labels, get_scrape_url, labels_to_string, parse_relabel_configs_data};
use crate::promutil::Labels;
use crate::quote_bytes;

pub fn write_metric_relabel_debug(dst: &mut String, metric: &str, relabel_configs: &str, err: Option<&str>) {
    write_relabel_debug(dst, false, metric, relabel_configs, err);
}

pub fn write_target_relabel_debug(dst: &mut String, metric: &str, relabel_configs: &str, err: Option<&str>) {
    write_relabel_debug(dst, true, metric, relabel_configs, err);
}

fn write_relabel_debug(
    dst: &mut String,
    is_target_relabel: bool,
    metric: &str,
    relabel_configs: &str,
    err: Option<&str>,
) {
    let metric = if metric.is_empty() { "{}" } else { metric };
    let steps = match err {
        Some(err) => Err(anyhow::anyhow!("{err}")),
        None => debug_steps(is_target_relabel, metric, relabel_configs),
    };
    match steps {
        Ok(steps) => write_steps_json(dst, &steps),
        Err(e) => {
            let msg = json_string(&format!("Error: {e:#}"));
            dst.push_str(&format!("{{\"status\": \"error\",\"error\":{msg}}}"));
        }
    }
}

fn debug_steps(is_target_relabel: bool, metric: &str, relabel_configs: &str) -> Result<Vec<DebugStep>> {
    let metric = normalize_input_labels(metric).context("cannot parse metric")?;
    let labels = Labels::from_string(&metric).context("cannot parse metric")?;
    let pcs = parse_relabel_configs_data(relabel_configs.as_bytes()).context("cannot parse relabel configs")?;
    Ok(new_debug_relabel_steps(&pcs, labels, is_target_relabel))
}

fn new_debug_relabel_steps<'a>(
    pcs: &'a ParsedConfigs,
    mut labels: Labels<'a>,
    is_target_relabel: bool,
) -> Vec<DebugStep> {
    let mut steps = pcs.apply_debug(&mut labels.labels);
    let mut output = labels_to_string(&labels.labels);
    let mut step = |rule: &str, labels: &Labels, steps: &mut Vec<DebugStep>| {
        let next = labels_to_string(&labels.labels);
        if next != output {
            steps.push(DebugStep { rule: rule.to_owned(), input: output.clone(), output: next.clone() });
            output = next;
        }
    };
    if is_target_relabel {
        if labels.get("instance").is_empty() {
            let address = labels.get("__address__").to_vec();
            if !address.is_empty() {
                labels.add("instance", address);
                step("add missing instance label from __address__ label", &labels, &mut steps);
            }
        }
        // The target URL is only shown by the HTML format.
        let _ = get_scrape_url(&labels, &Default::default());
        labels.remove_labels_with_double_underscore_prefix();
        step("remove labels with __ prefix", &labels, &mut steps);
    } else {
        finalize_labels(&mut labels.labels);
        step("remove labels with __ prefix except of __name__", &labels, &mut steps);
    }
    steps
}

fn changed_label_names(a: &Labels, b: &Labels) -> BTreeSet<Vec<u8>> {
    let names = a.labels.iter().chain(&b.labels).map(|l| l.name.to_vec());
    names.filter(|n| a.get(n) != b.get(n)).collect()
}

fn write_steps_json(dst: &mut String, steps: &[DebugStep]) {
    let mut has_error = false;
    let items: Vec<String> = steps
        .iter()
        .map(|s| {
            let input = Labels::from_string(&s.input);
            let output = Labels::from_string(&s.output);
            let empty = Labels::default();
            let changed = changed_label_names(input.as_ref().unwrap_or(&empty), output.as_ref().unwrap_or(&empty));
            let mut errors = Vec::new();
            let mut highlight = |labels: &Result<Labels>, color: &str, key: &str| match labels {
                Ok(labels) => labels_with_highlight(labels, &changed, color),
                Err(e) => {
                    errors.push(format!("\"{key}\":{}", json_string(&format!("{e:#}"))));
                    has_error = true;
                    String::new()
                }
            };
            let input = highlight(&input, "#D15757", "inLabelsMsg");
            let output = highlight(&output, "#4495e0", "outLabelsMsg");
            format!(
                "{{\"inLabels\":{},\"outLabels\":{},\"rule\":{},\"errors\": {{{}}}}}",
                json_string(&input),
                json_string(&output),
                json_string(&s.rule),
                errors.join(",")
            )
        })
        .collect();
    dst.push_str("{\"status\": \"success\",\"steps\": [");
    dst.push_str(&items.join(","));
    dst.push(']');
    if let (Some(first), Some(last), false) = (steps.first(), steps.last(), has_error) {
        dst.push_str(&format!(
            ",\"originalLabels\":{},\"resultingLabels\":{}",
            json_string(&format_labels(&first.input)),
            json_string(&format_labels(&last.output))
        ));
    }
    dst.push('}');
}

fn html_escape(b: &[u8]) -> String {
    String::from_utf8_lossy(b)
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn labels_with_highlight(labels: &Labels, highlight: &BTreeSet<Vec<u8>>, color: &str) -> String {
    let span = |name: &[u8], text: String| match highlight.contains(name) {
        true => format!("<span style=\"font-weight:bold;color:{color}\">{text}</span>"),
        false => text,
    };
    let mut rest: Vec<_> = labels.labels.iter().collect();
    let mut out = String::new();
    if let Some(i) = rest.iter().position(|l| *l.name == *b"__name__") {
        let name = rest.remove(i);
        if !name.value.is_empty() {
            out.push_str(&span(b"__name__", html_escape(&name.value)));
            if rest.is_empty() {
                return out;
            }
        }
    }
    let items: Vec<String> = rest
        .iter()
        .map(|l| {
            // Go's `{%q value %}`: a JSON string, then escaped for HTML.
            let value = html_escape(json_string(&String::from_utf8_lossy(&l.value)).as_bytes());
            span(&l.name, format!("{}={value}", html_escape(&l.name)))
        })
        .collect();
    format!("{out}{{{}}}", items.join(", "))
}

fn format_labels(s: &str) -> String {
    match Labels::from_string(s) {
        Ok(labels) => labels_with_highlight(&labels, &BTreeSet::new(), ""),
        Err(e) => {
            let e = html_escape(format!("{e:#}").as_bytes());
            format!("<span style=\"color: red\" title=\"error parsing labels: {e}\">error parsing labels: {e}</span>")
        }
    }
}

fn normalize_input_labels(metric: &str) -> Result<String> {
    let metric = metric.trim();
    if metric.contains('\n') {
        bail!("only one time series is allowed; got multiple lines");
    }
    let open = metric.contains('{');
    if open != metric.contains('}') {
        bail!("cannot unmarshal Prometheus line {}", quote_bytes(metric.as_bytes()));
    }
    Ok(if !open && metric.contains('=') { format!("{{{metric}}}") } else { metric.to_owned() })
}

#[cfg(test)]
mod tests;
