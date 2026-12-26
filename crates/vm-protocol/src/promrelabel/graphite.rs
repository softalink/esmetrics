//! `action: graphite`: extraction of labels from dot-separated metric names.

/// A `foo.*.bar` pattern.
#[derive(Debug)]
pub(super) struct MatchTemplate {
    parts: Vec<String>,
}

impl MatchTemplate {
    pub(super) fn new(s: &str) -> Self {
        let mut parts = Vec::new();
        for (i, p) in s.split('*').enumerate() {
            if i > 0 {
                parts.push("*".to_owned());
            }
            if !p.is_empty() {
                parts.push(p.to_owned());
            }
        }
        Self { parts }
    }

    /// Appends `s` and the parts matched by `*` to `dst`; returns false if `s` doesn't match.
    pub(super) fn matches<'s>(&self, dst: &mut Vec<&'s [u8]>, s: &'s [u8]) -> bool {
        dst.push(s);
        let mut s = s;
        if let Some(p) = self.parts.last()
            && p != "*"
            && !s.ends_with(p.as_bytes())
        {
            return false;
        }
        let mut parts = self.parts.iter();
        while let Some(p) = parts.next() {
            if p != "*" {
                let Some(rest) = s.strip_prefix(p.as_bytes()) else {
                    return false;
                };
                s = rest;
                continue;
            }
            let Some(p) = parts.next() else {
                if s.contains(&b'.') {
                    return false;
                }
                dst.push(s);
                return true;
            };
            let p = p.as_bytes();
            let Some(n) = s.windows(p.len()).position(|w| w == p) else {
                return false;
            };
            if s[..n].contains(&b'.') {
                return false;
            }
            dst.push(&s[..n]);
            s = &s[n + p.len()..];
        }
        s.is_empty()
    }
}

/// A `$1-${2}` replacement template.
#[derive(Debug)]
pub(super) struct ReplaceTemplate {
    /// The literal text of each part and the index of the match it refers to.
    parts: Vec<(String, Option<usize>)>,
}

impl ReplaceTemplate {
    pub(super) fn new(mut s: &str) -> Self {
        let mut parts = Vec::new();
        let mut push = |text: String, idx: Option<usize>| {
            if !text.is_empty() {
                parts.push((text, idx));
            }
        };
        loop {
            let Some(n) = s.find('$') else {
                push(s.to_owned(), None);
                break;
            };
            push(s[..n].to_owned(), None);
            s = &s[n + 1..];
            if let Some(body) = s.strip_prefix('{') {
                let Some(n) = body.find('}') else {
                    push(format!("${s}"), None);
                    break;
                };
                let idx = &body[..n];
                s = &body[n + 1..];
                push(format!("${{{idx}}}"), idx.parse().ok());
            } else {
                let n = s.bytes().take_while(u8::is_ascii_digit).count();
                let idx = &s[..n];
                s = &s[n..];
                push(format!("${idx}"), idx.parse().ok());
            }
        }
        Self { parts }
    }

    pub(super) fn expand(&self, dst: &mut Vec<u8>, matches: &[&[u8]]) {
        for (text, idx) in &self.parts {
            match idx.and_then(|i| matches.get(i)) {
                Some(m) => dst.extend_from_slice(m),
                None => dst.extend_from_slice(text.as_bytes()),
            }
        }
    }
}

#[derive(Debug)]
pub(super) struct LabelRule {
    pub target_label: String,
    pub template: ReplaceTemplate,
}

impl LabelRule {
    pub(super) fn new(target_label: &str, template: &str) -> Self {
        Self { target_label: target_label.to_owned(), template: ReplaceTemplate::new(template) }
    }
}

#[cfg(test)]
mod tests;
