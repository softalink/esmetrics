use anyhow::{Context, Result};

use super::compile::{CompiledRegex, compile};
use super::simplify::{get_literal, get_substring_literal, is_dot_op, or_values, parse_regexp, simplify_regex};
use super::syntax::{self, Op, Regexp, flags};

/// The fast paths shared by [`Regex`] and `PromRegex`, derived from the suffix of a regexp.
pub(super) struct Suffix {
    pub(super) dot_star: bool,
    pub(super) dot_plus: bool,
    /// `foo` for the suffix `.*foo.*`.
    pub(super) substr_dot_star: String,
    /// `foo` for the suffix `.+foo.+`.
    pub(super) substr_dot_plus: String,
    /// E.g. `["foo", "bar"]` for `foo|bar`.
    pub(super) or_values: Vec<String>,
}

impl Suffix {
    pub(super) fn new(suffix: &str) -> Self {
        let Ok(sre): Result<Regexp, _> = parse_regexp(suffix) else {
            vm_runtime::panicf!("BUG: cannot parse already verified regexp {suffix:?}");
        };
        Self {
            dot_star: is_dot_op(&sre, Op::Star),
            dot_plus: is_dot_op(&sre, Op::Plus),
            substr_dot_star: get_substring_literal(&sre, Op::Star),
            substr_dot_plus: get_substring_literal(&sre, Op::Plus),
            or_values: or_values(&sre).unwrap_or_default(),
        }
    }

    /// Applies the `.*`, `.+` and substring fast paths to `s`.
    #[inline]
    pub(super) fn fast_match(&self, s: &[u8]) -> Option<bool> {
        if self.dot_star {
            return Some(true);
        }
        if self.dot_plus {
            return Some(!s.is_empty());
        }
        if !self.substr_dot_star.is_empty() {
            return Some(contains(s, &self.substr_dot_star));
        }
        let sub = &self.substr_dot_plus;
        if sub.is_empty() {
            return None;
        }
        // `s` may contain the substring multiple times, so skip the first byte and find the first
        // occurrence followed by at least one more byte.
        if s.len() < sub.len() + 2 {
            return Some(false);
        }
        Some(find(&s[1..], sub.as_bytes()).is_some_and(|n| 1 + n + sub.len() < s.len()))
    }
}

/// Like Go's `strings.Index`, for strings which may not be valid UTF-8.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    // SAFETY: both pointers are valid for reads of the passed lengths.
    let p = unsafe { libc::memmem(haystack.as_ptr().cast(), haystack.len(), needle.as_ptr().cast(), needle.len()) };
    (!p.is_null()).then(|| p as usize - haystack.as_ptr() as usize)
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    find(haystack, needle.as_bytes()).is_some()
}

/// An optimized matcher for Go regexps, which match anywhere in a string.
///
/// Plain strings, alternations of them, prefix and substring matches are optimized.
pub struct Regex {
    expr: String,
    /// The literal prefix, e.g. `foo` for `foo(a|b)`.
    prefix: String,
    is_only_prefix: bool,
    suffix: Suffix,
    suffix_re: CompiledRegex,
}

impl Regex {
    pub fn new(expr: &str) -> Result<Self> {
        syntax::parse(expr, flags::PERL)?;
        let (prefix, suffix_expr) = simplify_regex(expr);
        let suffix = Suffix::new(&suffix_expr);
        let is_only_prefix = suffix.or_values.len() == 1 && suffix.or_values[0].is_empty();
        let anchored = if prefix.is_empty() { suffix_expr } else { format!("^(?:{suffix_expr})") };
        // Anchoring may produce an invalid regexp, e.g. when it exceeds the parser nesting limit.
        let suffix_re =
            compile(&anchored).with_context(|| format!("cannot compile regexp {expr:?} after anchoring"))?;
        Ok(Self { expr: expr.to_owned(), prefix, is_only_prefix, suffix, suffix_re })
    }

    /// Returns true if `s` matches the regexp. `s` may be any bytes, like a Go string.
    pub fn match_string(&self, s: impl AsRef<[u8]>) -> bool {
        let s = s.as_ref();
        if self.is_only_prefix {
            return contains(s, &self.prefix);
        }
        if self.prefix.is_empty() {
            return self.match_no_prefix(s);
        }
        self.match_with_prefix(s)
    }

    /// Returns the literals which every matching string contains.
    pub fn get_literals(&self) -> Vec<String> {
        let Ok(mut sre) = parse_regexp(&self.expr) else {
            vm_runtime::panicf!("BUG: cannot parse already verified regexp {:?}", self.expr);
        };
        while sre.op == Op::Capture {
            sre = sre.sub.remove(0);
        }
        if let Some(v) = get_literal(&sre) {
            return vec![v];
        }
        if sre.op != Op::Concat {
            return Vec::new();
        }
        sre.sub.iter().filter_map(get_literal).collect()
    }

    fn match_no_prefix(&self, s: &[u8]) -> bool {
        if let Some(matched) = self.suffix.fast_match(s) {
            return matched;
        }
        if self.suffix.or_values.is_empty() {
            return self.suffix_re.is_match(s);
        }
        self.suffix.or_values.iter().any(|v| contains(s, v))
    }

    fn match_with_prefix(&self, s: &[u8]) -> bool {
        let prefix = self.prefix.as_bytes();
        let Some(mut n) = find(s, prefix) else {
            return false;
        };
        let mut s = s;
        loop {
            // Where to retry from: the next byte after the start of the prefix occurrence.
            let next = &s[n + 1..];
            let tail = &s[n + prefix.len()..];
            // If these fail for the first occurrence, they fail for the later ones too.
            if let Some(matched) = self.suffix.fast_match(tail) {
                return matched;
            }
            let matched = if self.suffix.or_values.is_empty() {
                self.suffix_re.is_match(tail)
            } else {
                self.suffix.or_values.iter().any(|v| tail.starts_with(v.as_bytes()))
            };
            if matched {
                return true;
            }
            s = next;
            let Some(next_n) = find(s, prefix) else {
                return false;
            };
            n = next_n;
        }
    }
}

impl std::fmt::Display for Regex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.expr)
    }
}

#[cfg(test)]
mod tests;
