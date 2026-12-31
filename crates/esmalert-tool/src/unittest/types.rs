//! Results as error texts show them.
use esm_alert::datasource::{Label, labels_string};
use esm_runtime::gofmt::format_float;

/// A sample with parsed labels.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ParsedSample {
    pub labels: Vec<Label>,
    pub value: f64,
}

pub(super) fn parsed_samples_string(samples: &[ParsedSample]) -> String {
    if samples.is_empty() {
        return "nil".to_owned();
    }
    let sample = |s: &ParsedSample| {
        format!("{} {}", labels_string(&s.labels), format_float(s.value, 'e', None).replace('e', "E"))
    };
    samples.iter().map(sample).collect::<Vec<_>>().join(", ")
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct LabelAndAnnotation {
    pub labels: Vec<Label>,
    pub annotations: Vec<Label>,
}

impl LabelAndAnnotation {
    fn to_text(&self) -> String {
        format!("Labels:{}\nAnnotations:{}", labels_string(&self.labels), labels_string(&self.annotations))
    }
}

pub(super) fn alerts_string(alerts: &[LabelAndAnnotation]) -> String {
    if alerts.is_empty() {
        return "[]".to_owned();
    }
    let alert =
        |(i, a): (usize, &LabelAndAnnotation)| format!("{i}:{}", indent_lines(&format!("\n{}", a.to_text()), "  "));
    let alerts: Vec<String> = alerts.iter().enumerate().map(alert).collect();
    format!("[\n{}\n]", alerts.join(",\n"))
}

/// Prefixes every line but the first one with `indent`.
pub(super) fn indent_lines(lines: &str, indent: &str) -> String {
    lines.replace('\n', &format!("\n{indent}"))
}
