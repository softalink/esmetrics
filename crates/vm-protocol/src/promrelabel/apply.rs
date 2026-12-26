//! Application of the parsed rules to a label set.
use std::borrow::Cow;

use vm_runtime::panicf;

use super::config::{Action, CustomRegex, ParsedConfigs, ParsedRule};
use crate::prompb::Label;
use crate::quote_bytes;

/// The effect of one rule on a label set.
#[derive(Clone, Debug, PartialEq)]
pub struct DebugStep {
    pub rule: String,
    pub input: String,
    pub output: String,
}

impl ParsedConfigs {
    /// Applies the rules to `labels[offset..]`, then removes the labels with empty names or values.
    pub fn apply<'a>(&self, labels: &mut Vec<Label<'a>>, offset: usize) {
        for rule in &self.rules {
            rule.apply(labels, offset);
            if labels.len() == offset {
                return;
            }
        }
        remove_empty_labels(labels, offset);
    }

    /// Like [`ParsedConfigs::apply`], recording every step.
    pub fn apply_debug(&self, labels: &mut Vec<Label>) -> Vec<DebugStep> {
        let mut input = labels_to_string(labels);
        let mut steps = Vec::new();
        for rule in &self.rules {
            rule.apply(labels, 0);
            let output = labels_to_string(labels);
            steps.push(DebugStep { rule: rule.rule_original.clone(), input, output: output.clone() });
            input = output;
            if labels.is_empty() {
                return steps;
            }
        }
        remove_empty_labels(labels, 0);
        let output = labels_to_string(labels);
        if output != input {
            steps.push(DebugStep { rule: "remove empty labels".to_owned(), input, output });
        }
        steps
    }
}

fn remove_empty_labels(labels: &mut Vec<Label>, offset: usize) {
    retain_from(labels, offset, |l| !l.name.is_empty() && !l.value.is_empty());
}

fn retain_from<'a>(labels: &mut Vec<Label<'a>>, offset: usize, mut keep: impl FnMut(&Label<'a>) -> bool) {
    let mut i = 0;
    labels.retain(|l| {
        i += 1;
        i <= offset || keep(l)
    });
}

/// Drops the labels starting with `__`, except the metric name.
pub fn finalize_labels(labels: &mut Vec<Label>) {
    labels.retain(|l| !l.name.starts_with(b"__") || *l.name == *b"__name__");
}

pub(super) fn get_label_value<'l>(labels: &'l [Label], name: &[u8]) -> &'l [u8] {
    labels.iter().find(|l| *l.name == *name).map_or(b"", |l| &l.value)
}

fn set_label_value(labels: &mut Vec<Label>, offset: usize, name: &[u8], value: Vec<u8>) {
    match labels[offset..].iter_mut().find(|l| *l.name == *name) {
        Some(l) => l.value = Cow::Owned(value),
        None => labels.push(Label { name: Cow::Owned(name.to_vec()), value: Cow::Owned(value) }),
    }
}

fn concat_label_values(labels: &[Label], names: &[String], separator: &str) -> Vec<u8> {
    let mut dst = Vec::new();
    for (i, name) in names.iter().enumerate() {
        if i > 0 {
            dst.extend_from_slice(separator.as_bytes());
        }
        dst.extend_from_slice(get_label_value(labels, name.as_bytes()));
    }
    dst
}

/// Go's `regexp.Expand`: `$1`, `$name`, `${name}` and `$$` in `template`.
fn expand(dst: &mut String, template: &str, captures: &regex::Captures) {
    let mut rest = template;
    while let Some(n) = rest.find('$') {
        dst.push_str(&rest[..n]);
        rest = &rest[n + 1..];
        if let Some(r) = rest.strip_prefix('$') {
            dst.push('$');
            rest = r;
            continue;
        }
        let braced = rest.starts_with('{');
        let body = &rest[usize::from(braced)..];
        let len = body.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(body.len());
        if len == 0 || (braced && !body[len..].starts_with('}')) {
            // A malformed reference is literal text.
            dst.push('$');
            continue;
        }
        let name = &body[..len];
        rest = &body[len + usize::from(braced)..];
        let m = match name.parse::<usize>() {
            Ok(i) if name == "0" || !name.starts_with('0') => captures.get(i),
            _ => captures.name(name),
        };
        dst.push_str(m.map_or("", |m| m.as_str()));
    }
    dst.push_str(rest);
}

impl ParsedRule {
    /// The expansion of `template` for the match of the anchored regex on `source`.
    fn expand_capture_groups(&self, template: &str, source: &str) -> String {
        let captures = match &self.custom {
            Some(c) => c.anchored.captures(source),
            None => default_regex().captures(source),
        };
        let mut dst = String::new();
        if let Some(captures) = captures {
            expand(&mut dst, template, &captures);
        }
        dst
    }

    /// Replaces the whole of `s` if it matches, as `labelmap` does.
    fn replace_full_string(&self, s: &str) -> String {
        if let Some(c) = &self.custom {
            let CustomRegex { literal_prefix, literal_complete, original_source, .. } = c;
            if *literal_complete && !self.has_capture_group_in_replacement {
                return if s == literal_prefix { self.replacement.clone() } else { s.to_owned() };
            }
            let Some(suffix) = s.strip_prefix(literal_prefix.as_str()) else {
                return s.to_owned();
            };
            if self.replacement == "$1"
                && let Some(re_suffix) = original_source.strip_prefix(literal_prefix.as_str())
            {
                match re_suffix {
                    "(.*)" => return suffix.to_owned(),
                    "(.+)" => return if suffix.is_empty() { s.to_owned() } else { suffix.to_owned() },
                    _ => {}
                }
            }
            if !self.regex.match_string(s) || !c.anchored.is_match(s) {
                return s.to_owned();
            }
        }
        self.expand_capture_groups(&self.replacement, s)
    }

    /// Replaces every match in `s`, as `replace_all` does.
    fn replace_string_submatches(&self, s: &str) -> String {
        let original: &regex::Regex = match &self.custom {
            Some(c) => {
                if c.literal_complete && !self.has_capture_group_in_replacement && !s.contains(&c.literal_prefix) {
                    return s.to_owned();
                }
                &c.original
            }
            None => default_original_regex(),
        };
        original
            .replace_all(s, |captures: &regex::Captures| {
                let mut dst = String::new();
                expand(&mut dst, &self.replacement, captures);
                dst
            })
            .into_owned()
    }

    fn concat(&self, src: &[Label]) -> Vec<u8> {
        concat_label_values(src, &self.source_labels, &self.separator)
    }

    fn replace<'a>(&self, labels: &mut Vec<Label<'a>>, offset: usize) {
        let replacement: Cow<str> = if self.has_label_reference_in_replacement {
            let mut dst = Vec::new();
            fill_label_references(&mut dst, &self.replacement, &labels[offset..]);
            Cow::Owned(String::from_utf8_lossy(&dst).into_owned())
        } else {
            Cow::Borrowed(&self.replacement)
        };
        let source = self.concat(&labels[offset..]);
        if self.custom.is_none() && !self.has_capture_group_in_target_label {
            if replacement == "$1" {
                return set_label_value(labels, offset, self.target_label.as_bytes(), source);
            }
            if !self.has_capture_group_in_replacement {
                let value = replacement.into_owned().into_bytes();
                return set_label_value(labels, offset, self.target_label.as_bytes(), value);
            }
        }
        if !self.regex.match_string(&source) {
            return;
        }
        let source = String::from_utf8_lossy(&source);
        let value = if replacement == self.replacement.as_str() {
            self.replace_full_string(&source)
        } else {
            self.expand_capture_groups(&replacement, &source)
        };
        let name = match self.has_capture_group_in_target_label {
            true => Cow::Owned(self.expand_capture_groups(&self.target_label, &source)),
            false => Cow::Borrowed(self.target_label.as_str()),
        };
        set_label_value(labels, offset, name.as_bytes(), value.into_bytes());
    }

    pub(super) fn apply<'a>(&self, labels: &mut Vec<Label<'a>>, offset: usize) {
        if let Some(e) = &self.if_expr
            && !e.matches(&labels[offset..])
        {
            if self.action == Action::Keep {
                labels.truncate(offset);
            }
            return;
        }
        let src = &labels[offset..];
        match self.action {
            Action::Graphite => {
                let Some(template) = &self.graphite_match else { return };
                let metric_name = get_label_value(src, b"__name__").to_vec();
                let mut matches = Vec::new();
                if !template.matches(&mut matches, &metric_name) {
                    return;
                }
                for rule in &self.graphite_rules {
                    let mut value = Vec::new();
                    rule.template.expand(&mut value, &matches);
                    set_label_value(labels, offset, rule.target_label.as_bytes(), value);
                }
            }
            Action::Replace => self.replace(labels, offset),
            Action::ReplaceAll => {
                let source = self.concat(src);
                let source = String::from_utf8_lossy(&source);
                let value = self.replace_string_submatches(&source);
                if value != *source {
                    set_label_value(labels, offset, self.target_label.as_bytes(), value.into_bytes());
                }
            }
            Action::KeepIfContains | Action::DropIfContains => {
                let target = get_label_value(src, self.target_label.as_bytes());
                let contains = self.source_labels.iter().all(|name| {
                    let v = get_label_value(src, name.as_bytes());
                    v.is_empty() || target.windows(v.len()).any(|w| w == v)
                });
                if contains != (self.action == Action::KeepIfContains) {
                    labels.truncate(offset);
                }
            }
            Action::KeepIfEqual | Action::DropIfEqual => {
                let mut values = self.source_labels.iter().map(|n| get_label_value(src, n.as_bytes()));
                let first = values.next().unwrap_or_default();
                if values.all(|v| v == first) != (self.action == Action::KeepIfEqual) {
                    labels.truncate(offset);
                }
            }
            Action::KeepEqual | Action::DropEqual => {
                let equal = self.concat(src) == get_label_value(src, self.target_label.as_bytes());
                if equal != (self.action == Action::KeepEqual) {
                    labels.truncate(offset);
                }
            }
            Action::Keep => {
                if self.custom.is_some() && !self.regex.match_string(self.concat(src)) {
                    labels.truncate(offset);
                }
            }
            Action::Drop => {
                if self.custom.is_none() || self.regex.match_string(self.concat(src)) {
                    labels.truncate(offset);
                }
            }
            Action::HashMod => {
                let hash = xxh64(&self.concat(src)) % self.modulus;
                set_label_value(labels, offset, self.target_label.as_bytes(), hash.to_string().into_bytes());
            }
            Action::LabelMap => {
                // Labels appended here aren't visited, as Go iterates over the original slice.
                for i in offset..labels.len() {
                    let name = String::from_utf8_lossy(&labels[i].name).into_owned();
                    let new_name = self.replace_full_string(&name);
                    if new_name != name {
                        let value = labels[i].value.to_vec();
                        set_label_value(labels, offset, new_name.as_bytes(), value);
                    }
                }
            }
            Action::LabelMapAll => {
                for l in &mut labels[offset..] {
                    let name = String::from_utf8_lossy(&l.name);
                    let new_name = self.replace_string_submatches(&name);
                    if new_name != *name {
                        l.name = Cow::Owned(new_name.into_bytes());
                    }
                }
            }
            Action::LabelDrop => retain_from(labels, offset, |l| !self.regex.match_string(&l.name)),
            Action::LabelKeep => retain_from(labels, offset, |l| self.regex.match_string(&l.name)),
            Action::Uppercase | Action::Lowercase => {
                let source = self.concat(src);
                let source = String::from_utf8_lossy(&source);
                let value = match self.action {
                    Action::Uppercase => source.to_uppercase(),
                    _ => source.to_lowercase(),
                };
                set_label_value(labels, offset, self.target_label.as_bytes(), value.into_bytes());
            }
        }
    }
}

fn default_regex() -> &'static regex::Regex {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| new_regex("^(.*)$"));
    &RE
}

fn default_original_regex() -> &'static regex::Regex {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| new_regex(".*"));
    &RE
}

fn new_regex(expr: &str) -> regex::Regex {
    match regex::Regex::new(expr) {
        Ok(re) => re,
        Err(e) => panicf!("BUG: unexpected error: {}", e),
    }
}

fn xxh64(b: &[u8]) -> u64 {
    xxhash_rust::xxh64::xxh64(b, 0)
}

/// Replaces `{{label}}` in `replacement` with the label value.
pub(super) fn fill_label_references(dst: &mut Vec<u8>, replacement: &str, labels: &[Label]) {
    let mut s = replacement;
    while let Some(n) = s.find("{{") {
        dst.extend_from_slice(&s.as_bytes()[..n]);
        s = &s[n + 2..];
        let Some(n) = s.find("}}") else {
            dst.extend_from_slice(b"{{");
            break;
        };
        dst.extend_from_slice(get_label_value(labels, &s.as_bytes()[..n]));
        s = &s[n + 2..];
    }
    dst.extend_from_slice(s.as_bytes());
}

/// Formats labels as `name{label="value",...}`, sorted by label name.
pub fn labels_to_string(labels: &[Label]) -> String {
    let mut sorted: Vec<&Label> = labels.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut metric_name = String::new();
    if let Some(i) = sorted.iter().position(|l| *l.name == *b"__name__") {
        metric_name = String::from_utf8_lossy(&sorted.remove(i).value).into_owned();
    }
    if !metric_name.is_empty() && sorted.is_empty() {
        return metric_name;
    }
    let items: Vec<String> =
        sorted.iter().map(|l| format!("{}={}", String::from_utf8_lossy(&l.name), quote_bytes(&l.value))).collect();
    format!("{metric_name}{{{}}}", items.join(","))
}

pub fn sort_labels(labels: &mut [Label]) {
    labels.sort_by(|a, b| a.name.cmp(&b.name));
}

/// Replaces the characters unsupported in label names with `_`.
pub fn sanitize_label_name(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect()
}

/// Replaces the characters unsupported in metric names with `_`.
pub fn sanitize_metric_name(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == ':' { c } else { '_' }).collect()
}

#[cfg(test)]
mod tests;
