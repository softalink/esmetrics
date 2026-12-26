use anyhow::{Context, Result};

use super::compile::compile;
use super::regex::Suffix;
use super::simplify::simplify_prom_regex;
use super::syntax::{self, flags};
use crate::bytesutil::FastStringMatcher;

/// An optimized matcher for Prometheus-like regexps, which are anchored at both ends.
///
/// Plain strings, alternations of them, prefix and substring matches are optimized. The results of
/// the other regexps are cached per input string.
pub struct PromRegex {
    expr: String,
    /// The literal prefix, e.g. `foo` for `foo(a|b)`.
    prefix: String,
    is_only_prefix: bool,
    suffix: Suffix,
    /// Matches `^(?:suffix)$`.
    suffix_matcher: FastStringMatcher<[u8]>,
}

impl PromRegex {
    pub fn new(expr: &str) -> Result<Self> {
        syntax::parse(expr, flags::PERL)?;
        let (prefix, suffix_expr) = simplify_prom_regex(expr);
        let suffix = Suffix::new(&suffix_expr);
        let is_only_prefix = suffix.or_values.len() == 1 && suffix.or_values[0].is_empty();
        // Anchoring may produce an invalid regexp, e.g. when it exceeds the parser nesting limit.
        let re = compile(&format!("^(?:{suffix_expr})$"))
            .with_context(|| format!("cannot compile regexp {expr:?} after anchoring"))?;
        let suffix_matcher = FastStringMatcher::new(move |s: &[u8]| re.is_match(s));
        Ok(Self { expr: expr.to_owned(), prefix, is_only_prefix, suffix, suffix_matcher })
    }

    /// Returns true if the whole `s` matches the regexp. `s` may be any bytes, like a Go string.
    pub fn match_string(&self, s: impl AsRef<[u8]>) -> bool {
        let s = s.as_ref();
        if self.is_only_prefix {
            return s == self.prefix.as_bytes();
        }
        let Some(s) = s.strip_prefix(self.prefix.as_bytes()) else {
            return false;
        };
        if let Some(matched) = self.suffix.fast_match(s) {
            return matched;
        }
        if !self.suffix.or_values.is_empty() {
            return self.suffix.or_values.iter().any(|v| v.as_bytes() == s);
        }
        self.suffix_matcher.matches(s)
    }
}

impl std::fmt::Display for PromRegex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.expr)
    }
}

#[cfg(test)]
mod tests;
