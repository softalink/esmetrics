//! Application of the parsed rules to a label set.
use std::borrow::Cow;
use std::sync::Arc;

use esm_runtime::panicf;
use esm_util::bytesutil::FastStringTransformer;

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
    pub fn apply<'a>(&'a self, labels: &mut Vec<Label<'a>>, offset: usize) {
        for rule in &self.rules {
            rule.apply(labels, offset);
            if labels.len() == offset {
                return;
            }
        }
        remove_empty_labels(labels, offset);
    }

    /// Like [`ParsedConfigs::apply`], recording every step.
    pub fn apply_debug<'a>(&'a self, labels: &mut Vec<Label<'a>>) -> Vec<DebugStep> {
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

fn set_label_value<'a>(labels: &mut Vec<Label<'a>>, offset: usize, name: &'a [u8], value: Cow<'a, [u8]>) {
    match labels[offset..].iter_mut().find(|l| *l.name == *name) {
        Some(l) => l.value = value,
        None => labels.push(Label { name: Cow::Borrowed(name), value }),
    }
}

/// `s[start..]`, still borrowed if `s` is.
fn suffix(s: Cow<'_, [u8]>, start: usize) -> Cow<'_, [u8]> {
    match s {
        Cow::Borrowed(b) => Cow::Borrowed(&b[start..]),
        Cow::Owned(mut v) => {
            v.drain(..start);
            Cow::Owned(v)
        }
    }
}

fn concat_label_values(labels: &[Label], names: &[String], separator: &str) -> Vec<u8> {
    // The usual few values are looked up once and copied into a buffer of the exact size.
    let mut values: [&[u8]; 4] = [b""; 4];
    let mut len = separator.len() * names.len().saturating_sub(1);
    for (value, name) in values.iter_mut().zip(names) {
        *value = get_label_value(labels, name.as_bytes());
        len += value.len();
    }
    let mut dst = Vec::with_capacity(len);
    for (i, name) in names.iter().enumerate() {
        if i > 0 {
            dst.extend_from_slice(separator.as_bytes());
        }
        dst.extend_from_slice(values.get(i).copied().unwrap_or_else(|| get_label_value(labels, name.as_bytes())));
    }
    dst
}

/// Go's `regexp.Expand`: `$1`, `$name`, `${name}` and `$$` in `template`.
pub fn expand(dst: &mut String, template: &str, captures: &regex::Captures) {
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

/// `from_utf8_lossy` with a fast check of the usual, valid case.
fn text(b: &[u8]) -> Cow<'_, str> {
    std::str::from_utf8(b).map_or_else(|_| String::from_utf8_lossy(b), Cow::Borrowed)
}

/// The result of replacing a whole string.
enum Replaced<'r> {
    Unchanged,
    /// The input from this position.
    Suffix(usize),
    Literal(&'r str),
    Expanded(&'r str),
}

impl Replaced<'_> {
    fn as_str<'s>(&'s self, input: &'s str) -> &'s str {
        match self {
            Replaced::Unchanged => input,
            Replaced::Suffix(start) => &input[*start..],
            Replaced::Literal(s) => s,
            Replaced::Expanded(s) => s,
        }
    }
}

/// The expansion of `template` for the match of the anchored regex on `source`; `None` is the
/// default regex.
fn expand_anchored(anchored: Option<&regex::Regex>, template: &str, source: &str) -> Option<String> {
    let captures = anchored.unwrap_or_else(|| default_regex()).captures(source)?;
    let mut dst = String::new();
    expand(&mut dst, template, &captures);
    Some(dst)
}

/// A regex of the form `literal(...)` with a replacement which uses `$1` once, such as `x$1` for
/// `inst(.+)`. The expansion of a match is a concatenation, cheaper than a lookup in the
/// replacements cache.
struct SuffixTemplate {
    /// The length of the literal before the group.
    skip: usize,
    before: Box<str>,
    after: Box<str>,
}

impl SuffixTemplate {
    fn new(source: &str, replacement: &str) -> Option<Self> {
        let (literal, group) = source.split_at(source.find('(')?);
        // `replace_full_string` already borrows the suffix for the common `(.+)` with `$1`.
        if replacement == "$1" && matches!(group, "(.+)" | "(.*)") {
            return None;
        }
        let body = group.strip_prefix('(')?.strip_suffix(')')?;
        // Without brackets and escapes inside, the last parenthesis closes the first one.
        if !literal.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':')
            || body.starts_with('?')
            || body.contains(['(', ')', '[', '\\'])
        {
            return None;
        }
        let (before, reference) = replacement.split_once('$')?;
        let after = reference.strip_prefix("{1}").or_else(|| {
            // `$1x` names the group `1x`.
            reference.strip_prefix('1').filter(|a| !a.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
        })?;
        (!after.contains('$')).then(|| Self { skip: literal.len(), before: before.into(), after: after.into() })
    }

    /// Whether [`SuffixTemplate::expand`] may be used on `name`: `.` may not match a newline, and
    /// the general path replaces invalid UTF-8.
    fn handles(name: &[u8]) -> bool {
        !name.contains(&b'\n') && std::str::from_utf8(name).is_ok()
    }

    /// The replacement of `name`, which the regex matches. The suffix alone stays borrowed.
    fn expand<'a>(&self, name: &Cow<'a, [u8]>) -> Cow<'a, [u8]> {
        if self.before.is_empty() && self.after.is_empty() {
            return match name {
                Cow::Borrowed(b) => Cow::Borrowed(&b[self.skip..]),
                Cow::Owned(v) => Cow::Owned(v[self.skip..].to_vec()),
            };
        }
        let suffix = &name[self.skip..];
        let mut dst = Vec::with_capacity(self.before.len() + suffix.len() + self.after.len());
        dst.extend_from_slice(self.before.as_bytes());
        dst.extend_from_slice(suffix);
        dst.extend_from_slice(self.after.as_bytes());
        Cow::Owned(dst)
    }
}

/// The results of a rule's replacements by input, as Go caches them.
pub(super) struct Replacers {
    full: FastStringTransformer<str>,
    submatches: FastStringTransformer<str>,
    suffix_template: Option<SuffixTemplate>,
}

impl Replacers {
    pub(super) fn new(custom: Option<&CustomRegex>, replacement: &str) -> Self {
        let suffix_template = custom.and_then(|c| SuffixTemplate::new(&c.original_source, replacement));
        let anchored = custom.map(|c| Arc::clone(&c.anchored));
        let original = custom.map(|c| Arc::clone(&c.original));
        let (full_replacement, replacement) = (replacement.to_owned(), replacement.to_owned());
        let full = FastStringTransformer::new(move |s: &str| {
            let anchored: Option<&regex::Regex> = anchored.as_deref().map(|r| &**r);
            expand_anchored(anchored, &full_replacement, s).unwrap_or_else(|| s.to_owned())
        });
        let submatches = FastStringTransformer::new(move |s: &str| {
            let original: &regex::Regex = match &original {
                Some(r) => r,
                None => default_original_regex(),
            };
            let expand_match = |captures: &regex::Captures| {
                let mut dst = String::new();
                expand(&mut dst, &replacement, captures);
                dst
            };
            original.replace_all(s, expand_match).into_owned()
        });
        Self { full, submatches, suffix_template }
    }
}

impl std::fmt::Debug for Replacers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Replacers")
    }
}

impl ParsedRule {
    /// The expansion of `template` for the match of the anchored regex on `source`.
    fn expand_capture_groups(&self, template: &str, source: &str) -> String {
        let anchored: Option<&regex::Regex> = self.custom.as_ref().map(|c| &**c.anchored);
        expand_anchored(anchored, template, source).unwrap_or_default()
    }

    /// Replaces the whole of `s` if it matches, as `labelmap` does, and passes the result to
    /// `read`, which must not apply this rule. `matched` tells that the regex is already known
    /// to match.
    fn replace_full_string<R>(&self, s: &str, matched: bool, read: impl FnOnce(Replaced) -> R) -> R {
        if let Some(c) = &self.custom {
            let CustomRegex { literal_prefix, literal_complete, original_source, .. } = c;
            if *literal_complete && !self.has_capture_group_in_replacement {
                let matches = s == literal_prefix;
                return read(if matches { Replaced::Literal(&self.replacement) } else { Replaced::Unchanged });
            }
            let Some(rest) = s.strip_prefix(literal_prefix.as_str()) else {
                return read(Replaced::Unchanged);
            };
            if self.replacement == "$1"
                && let Some(re_suffix) = original_source.strip_prefix(literal_prefix.as_str())
            {
                match re_suffix {
                    "(.*)" => return read(Replaced::Suffix(literal_prefix.len())),
                    "(.+)" if rest.is_empty() => return read(Replaced::Unchanged),
                    "(.+)" => return read(Replaced::Suffix(literal_prefix.len())),
                    _ => {}
                }
            }
            if !matched && !self.regex.match_string(s) {
                return read(Replaced::Unchanged);
            }
        }
        self.replacers.full.transform_with(s, |expanded| read(Replaced::Expanded(expanded)))
    }

    /// Replaces every match in `s`, as `replace_all` does. `None` if there is surely no match.
    fn replace_string_submatches(&self, s: &str) -> Option<Arc<str>> {
        if let Some(c) = &self.custom
            && c.literal_complete
            && !self.has_capture_group_in_replacement
            && !s.contains(&c.literal_prefix)
        {
            return None;
        }
        Some(self.replacers.submatches.transform(s))
    }

    /// The joined values of the source labels, borrowed if possible.
    fn concat<'a>(&self, src: &[Label<'a>]) -> Cow<'a, [u8]> {
        if let [name] = self.source_labels.as_slice() {
            let label = src.iter().find(|l| *l.name == *name.as_bytes());
            return label.map_or(Cow::Borrowed(b""), |l| l.value.clone());
        }
        Cow::Owned(concat_label_values(src, &self.source_labels, &self.separator))
    }

    fn replace<'a>(&'a self, labels: &mut Vec<Label<'a>>, offset: usize) {
        let replacement: Cow<'a, str> = if self.has_label_reference_in_replacement {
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
                let value = match replacement {
                    Cow::Borrowed(s) => Cow::Borrowed(s.as_bytes()),
                    Cow::Owned(s) => Cow::Owned(s.into_bytes()),
                };
                return set_label_value(labels, offset, self.target_label.as_bytes(), value);
            }
        }
        if !self.regex.match_string(&source) {
            return;
        }
        let text = text(&source);
        let name = match self.has_capture_group_in_target_label {
            true => Cow::Owned(self.expand_capture_groups(&self.target_label, &text)),
            false => Cow::Borrowed(self.target_label.as_str()),
        };
        let value = if replacement == self.replacement.as_str() {
            // The source bytes are the text unless they were invalid UTF-8.
            let valid = matches!(text, Cow::Borrowed(_));
            // The new bytes, or where the value starts in the source.
            let replaced = self.replace_full_string(&text, true, |replaced| match replaced {
                Replaced::Unchanged if valid => Err(0),
                Replaced::Suffix(start) if valid => Err(start),
                replaced => Ok(replaced.as_str(&text).as_bytes().to_vec()),
            });
            drop(text);
            match replaced {
                Ok(value) => Cow::Owned(value),
                Err(start) => suffix(source, start),
            }
        } else {
            Cow::Owned(self.expand_capture_groups(&replacement, &text).into_bytes())
        };
        match name {
            Cow::Borrowed(name) => set_label_value(labels, offset, name.as_bytes(), value),
            // The name comes from capture groups.
            Cow::Owned(name) => match labels[offset..].iter_mut().find(|l| *l.name == *name.as_bytes()) {
                Some(l) => l.value = value,
                None => labels.push(Label { name: Cow::Owned(name.into_bytes()), value }),
            },
        }
    }

    /// The new name `labelmap` gives to a label, if it differs.
    fn map_label_name<'a>(&self, name: &Cow<'a, [u8]>) -> Option<Cow<'a, [u8]>> {
        // Most names lack the literal prefix, which is cheap to tell from the bytes, as Go does.
        if let Some(c) = &self.custom {
            if !name.starts_with(c.literal_prefix.as_bytes()) {
                return None;
            }
            if let Some(template) = &self.replacers.suffix_template
                && SuffixTemplate::handles(name)
            {
                let new_name = self.regex.match_string(name).then(|| template.expand(name))?;
                return (*new_name != **name).then_some(new_name);
            }
        }
        let text = text(name);
        self.replace_full_string(&text, false, |replaced| {
            if replaced.as_str(&text) == text {
                return None;
            }
            Some(match (replaced, name) {
                (Replaced::Suffix(start), Cow::Borrowed(b)) if matches!(text, Cow::Borrowed(_)) => {
                    Cow::Borrowed(&b[start..])
                }
                (replaced, _) => Cow::Owned(replaced.as_str(&text).as_bytes().to_vec()),
            })
        })
    }

    pub(super) fn apply<'a>(&'a self, labels: &mut Vec<Label<'a>>, offset: usize) {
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
                    set_label_value(labels, offset, rule.target_label.as_bytes(), Cow::Owned(value));
                }
            }
            Action::Replace => self.replace(labels, offset),
            Action::ReplaceAll => {
                let source = self.concat(src);
                let source = text(&source);
                if let Some(value) = self.replace_string_submatches(&source)
                    && *value != *source
                {
                    let value = Cow::Owned(value.as_bytes().to_vec());
                    set_label_value(labels, offset, self.target_label.as_bytes(), value);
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
                let equal = *self.concat(src) == *get_label_value(src, self.target_label.as_bytes());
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
                let value = Cow::Owned(hash.to_string().into_bytes());
                set_label_value(labels, offset, self.target_label.as_bytes(), value);
            }
            Action::LabelMap => {
                // Labels appended here aren't visited, as Go iterates over the original slice.
                for i in offset..labels.len() {
                    let Some(name) = self.map_label_name(&labels[i].name) else {
                        continue;
                    };
                    let value = labels[i].value.clone();
                    match labels[offset..].iter_mut().find(|l| l.name == name) {
                        Some(l) => l.value = value,
                        None => labels.push(Label { name, value }),
                    }
                }
            }
            Action::LabelMapAll => {
                for l in &mut labels[offset..] {
                    let name = text(&l.name);
                    if let Some(new_name) = self.replace_string_submatches(&name)
                        && *new_name != *name
                    {
                        l.name = Cow::Owned(new_name.as_bytes().to_vec());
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
                let value = Cow::Owned(value.into_bytes());
                set_label_value(labels, offset, self.target_label.as_bytes(), value);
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

/// Replaces the characters unsupported by Prometheus in metric and label names.
pub fn fix_prom_compatible_naming(labels: &mut [Label<'_>]) {
    let is_valid =
        |s: &[u8], colon: bool| s.iter().all(|&c| c.is_ascii_alphanumeric() || c == b'_' || (colon && c == b':'));
    for label in labels {
        if label.name.as_ref() == b"__name__" {
            if !is_valid(&label.value, true) {
                let value = sanitize_metric_name(&String::from_utf8_lossy(&label.value));
                label.value = value.into_bytes().into();
            }
        } else if !is_valid(&label.name, false) {
            let name = sanitize_label_name(&String::from_utf8_lossy(&label.name));
            label.name = name.into_bytes().into();
        }
    }
}

#[cfg(test)]
mod tests;
