//! Go's `regexp` matching on top of the `regex` crate.
//!
//! The pattern is parsed with Go syntax and re-emitted from the parse tree with every class, anchor
//! and flag spelled out, so both engines agree on the meaning.
use std::fmt::Write;

use anyhow::{Context, Result};

use super::compact::Program;
use super::syntax::{self, Op, Regexp, flags};

/// Bigger regexps are matched by [`Program`], which is slower, but takes far less memory than the
/// `regex` crate: the limit of its compiled program, and the limit of the class ranges over all the
/// copies, which it would spell out and parse before reaching the former.
const SIZE_LIMIT: usize = 4 << 20;
const MAX_CLASS_RANGES: usize = 1 << 15;
/// Go limits the tree height to 1000; every level may emit a couple of groups.
const NEST_LIMIT: u32 = 5000;

/// A compiled Go regexp.
#[derive(Debug)]
pub struct CompiledRegex {
    engine: Engine,
}

#[derive(Debug)]
enum Engine {
    Regex(regex::bytes::Regex),
    Compact(Program),
}

impl CompiledRegex {
    /// Reports whether `s` contains any match, like `regexp.MatchString`.
    pub fn is_match(&self, s: impl AsRef<[u8]>) -> bool {
        let s = s.as_ref();
        let utf8 = std::str::from_utf8(s);
        match &self.engine {
            Engine::Regex(re) if utf8.is_ok() => re.is_match(s),
            Engine::Regex(re) => re.is_match(decode_like_go(s).as_bytes()),
            Engine::Compact(prog) => match utf8 {
                Ok(s) => prog.is_match(s),
                Err(_) => prog.is_match(&decode_like_go(s)),
            },
        }
    }
}

/// Replaces every byte of an invalid UTF-8 sequence with U+FFFD, which is how Go's `regexp` reads
/// it. `String::from_utf8_lossy` emits a single U+FFFD for a truncated sequence instead.
fn decode_like_go(s: &[u8]) -> String {
    let mut decoded = String::with_capacity(s.len());
    for chunk in s.utf8_chunks() {
        decoded.push_str(chunk.valid());
        decoded.extend(chunk.invalid().iter().map(|_| char::REPLACEMENT_CHARACTER));
    }
    decoded
}

/// Compiles `expr` like Go's `regexp.Compile`.
pub fn compile(expr: &str) -> Result<CompiledRegex> {
    let tree = syntax::parse(expr, syntax::flags::PERL)?;
    let compact = || Ok(CompiledRegex { engine: Engine::Compact(Program::new(&tree)) });
    if class_ranges(&tree) > MAX_CLASS_RANGES {
        return compact();
    }
    let mut pattern = String::new();
    emit(&mut pattern, &tree);
    let built = regex::bytes::RegexBuilder::new(&pattern).size_limit(SIZE_LIMIT).nest_limit(NEST_LIMIT).build();
    match built {
        Ok(re) => Ok(CompiledRegex { engine: Engine::Regex(re) }),
        Err(regex::Error::CompiledTooBig(_)) => compact(),
        Err(err) => Err(err).with_context(|| format!("cannot compile regexp {expr:?}")),
    }
}

/// The number of ranges of all the classes, counting every copy of a repeated one.
fn class_ranges(re: &Regexp) -> usize {
    let own = if re.op == Op::CharClass { re.rune.len() / 2 } else { 0 };
    let total = re.sub.iter().map(class_ranges).fold(own, usize::saturating_add);
    if re.op != Op::Repeat {
        return total;
    }
    // `max` is -1 without an upper bound.
    total.saturating_mul(re.min.max(re.max).max(1) as usize)
}

fn emit_rune(p: &mut String, r: u32) {
    // Writing to a String cannot fail.
    let _ = write!(p, r"\x{{{r:x}}}");
}

fn emit_class(p: &mut String, ranges: &[u32]) {
    let start = p.len();
    p.push('[');
    for r in ranges.as_chunks::<2>().0.iter() {
        // Surrogates don't occur in strings, so cut them out of the range.
        for (lo, hi) in [(r[0], r[1].min(0xD7FF)), (r[0].max(0xE000), r[1])] {
            if lo <= hi {
                emit_rune(p, lo);
                p.push('-');
                emit_rune(p, hi);
            }
        }
    }
    if p.len() == start + 1 {
        p.truncate(start);
        p.push_str(NO_MATCH);
        return;
    }
    p.push(']');
}

const NO_MATCH: &str = r"[^\x00-\x{10FFFF}]";

fn emit(p: &mut String, re: &Regexp) {
    match re.op {
        Op::NoMatch => p.push_str(NO_MATCH),
        Op::EmptyMatch => p.push_str("(?:)"),
        Op::Literal => {
            let fold = re.flags & flags::FOLD_CASE != 0;
            p.push_str(if fold { "(?i:" } else { "(?:" });
            for &r in &re.rune {
                if char::from_u32(r).is_some() {
                    emit_rune(p, r);
                } else {
                    p.push_str(NO_MATCH);
                }
            }
            p.push(')');
        }
        Op::CharClass => emit_class(p, &re.rune),
        Op::AnyCharNotNL => p.push_str(r"[^\n]"),
        Op::AnyChar => p.push_str("(?s:.)"),
        Op::BeginLine => p.push_str("(?m:^)"),
        Op::EndLine => p.push_str("(?m:$)"),
        Op::BeginText => p.push_str(r"\A"),
        Op::EndText => p.push_str(r"\z"),
        // Go's word boundaries are ASCII-only.
        Op::WordBoundary => p.push_str(r"(?-u:\b)"),
        Op::NoWordBoundary => p.push_str(r"(?-u:\B)"),
        Op::Capture => {
            p.push_str("(?:");
            emit(p, &re.sub[0]);
            p.push(')');
        }
        Op::Star | Op::Plus | Op::Quest | Op::Repeat => {
            p.push_str("(?:");
            emit(p, &re.sub[0]);
            p.push(')');
            match re.op {
                Op::Star => p.push('*'),
                Op::Plus => p.push('+'),
                Op::Quest => p.push('?'),
                _ if re.max < 0 => {
                    let _ = write!(p, "{{{},}}", re.min);
                }
                _ => {
                    let _ = write!(p, "{{{},{}}}", re.min, re.max);
                }
            }
        }
        Op::Concat => re.sub.iter().for_each(|sub| emit(p, sub)),
        Op::Alternate => {
            p.push_str("(?:");
            for (i, sub) in re.sub.iter().enumerate() {
                if i > 0 {
                    p.push('|');
                }
                emit(p, sub);
            }
            p.push(')');
        }
        // The parser never leaves pseudo operators in a tree.
        Op::LeftParen | Op::VerticalBar => {}
    }
}

#[cfg(test)]
mod tests {
    use super::compile;

    /// The expectations are the results of Go's `regexp.MatchString`.
    #[test]
    fn matches_like_go() {
        let f = |expr: &str, s: &str, expected: bool| {
            assert_eq!(compile(expr).unwrap().is_match(s), expected, "{expr:?} {s:?}");
        };
        f("a.b", "a\nb", false);
        f("(?s)a.b", "a\nb", true);
        f("a$", "a\n", false);
        f("(?m)a$", "a\n", true);
        f(r"\d", "١", false);
        f(r"a\b", "aб", true);
        f(r"a\Bb", "ab", true);
        f("(?i)straße", "STRASSE", false);
        f("(?i)k", "\u{212A}", true);
        f(r"[^\x00-\x{10FFFF}]", "a", false);
        f(r"\p{Greek}+", "αβγ", true);
        f(r"\pL", "1", false);
        f("[[:^alpha:]]", "a", false);
        // These scripts are new in Unicode 17.
        f(r"^\p{Sidetic}$", "\u{10940}", true);
        f(r"^\P{tai_yo}$", "\u{10940}", true);
    }
}

#[cfg(test)]
mod no_panic_tests {
    use crate::regexutil::{PromRegex, Regex, get_or_values_prom_regex, simplify_regex};

    /// Removing `(?:)` from the simplified string breaks the escaped `\(?:` followed by `)`. Go
    /// panics on such input; a query must not abort the process here.
    #[test]
    fn broken_simplified_string_does_not_panic() {
        let expr = r"y*(z|x\(?:)w";
        let (prefix, suffix) = simplify_regex(expr);
        assert!(compile_ok(&suffix), "prefix={prefix:?} suffix={suffix:?}");
        get_or_values_prom_regex(expr);
        assert!(Regex::new(expr).unwrap().match_string("x:w"));
        let pr = PromRegex::new(expr).unwrap();
        assert!(pr.match_string("yx(:w"));
        assert!(pr.match_string("zw"));
        assert!(!pr.match_string("yz"));
    }

    fn compile_ok(expr: &str) -> bool {
        super::compile(expr).is_ok()
    }
}
