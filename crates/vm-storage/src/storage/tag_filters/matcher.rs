//! Optimized matching of regexps.
use vm_runtime::panicf;
use vm_util::bytesutil::FastStringMatcher;
use vm_util::regexutil::syntax::{self, Op, Regexp, flags};

// These cost values are used for sorting tag filters in ascending order or the required CPU time for execution.
//
// These values are obtained from BenchmarkOptimizedReMatchCost benchmark in Go.
pub(super) const FULL_MATCH_COST: u64 = 1;
const PREFIX_MATCH_COST: u64 = 2;
const LITERAL_MATCH_COST: u64 = 3;
const SUFFIX_MATCH_COST: u64 = 4;
const MIDDLE_MATCH_COST: u64 = 6;
const RE_MATCH_COST: u64 = 100;

/// Matches a string against a regexp.
pub(super) enum Matcher {
    /// `foo|bar|...`
    OrValues(Vec<Vec<u8>>),
    /// `.*`
    Any,
    /// `.+`
    NonEmpty,
    /// `prefix.*`, or `prefix.+` if `min_tail` is 1
    Prefix { prefix: Vec<u8>, min_tail: usize },
    /// `.*suffix`, or `.+suffix` if `min_head` is 1
    Suffix { suffix: Vec<u8>, min_head: usize },
    /// `.*middle.*`; there is `.+` instead of `.*` where `min_head` or `min_tail` is 1
    Middle { middle: Vec<u8>, min_head: usize, min_tail: usize },
    /// An arbitrary regexp. The string must end with `suffix` and must contain `literals` in the given order,
    /// which is verified before applying the regexp.
    Regexp { suffix: Vec<u8>, literals: Vec<Vec<u8>>, re: Box<FastStringMatcher<[u8]>> },
}

impl std::fmt::Debug for Matcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::OrValues(_) => "OrValues",
            Self::Any => "Any",
            Self::NonEmpty => "NonEmpty",
            Self::Prefix { .. } => "Prefix",
            Self::Suffix { .. } => "Suffix",
            Self::Middle { .. } => "Middle",
            Self::Regexp { .. } => "Regexp",
        })
    }
}

/// Returns the position of `needle` in `b`.
fn find(b: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    b.windows(needle.len()).position(|w| w == needle)
}

impl Matcher {
    /// Returns the matcher with its cost.
    pub(super) fn from_or_values(or_values: Vec<Vec<u8>>) -> (Self, u64) {
        let cost = or_values.len() as u64 * LITERAL_MATCH_COST;
        (Self::OrValues(or_values), cost)
    }

    pub(super) fn is_match(&self, b: &[u8]) -> bool {
        match self {
            Self::OrValues(values) => values.iter().any(|v| v == b),
            Self::Any => true,
            Self::NonEmpty => !b.is_empty(),
            Self::Prefix { prefix, min_tail } => b.strip_prefix(&prefix[..]).is_some_and(|s| s.len() >= *min_tail),
            Self::Suffix { suffix, min_head } => b.strip_suffix(&suffix[..]).is_some_and(|s| s.len() >= *min_head),
            Self::Middle { middle, min_head, min_tail } => {
                b.len() >= middle.len() + min_head + min_tail
                    && find(&b[*min_head..b.len() - min_tail], middle).is_some()
            }
            Self::Regexp { suffix, literals, re } => {
                if !b.ends_with(suffix) {
                    // Fast path - b has no the given suffix
                    return false;
                }
                let mut tail = b;
                for literal in literals {
                    match find(tail, literal) {
                        Some(n) => tail = &tail[n + literal.len()..],
                        // Fast path - b doesn't match the regexp.
                        None => return false,
                    }
                }
                // Fall back to slow path.
                re.matches(b)
            }
        }
    }
}

/// Returns an optimized matcher for `expr`, together with the literal suffix of `expr` and the cost of the matcher.
///
/// `re_match` matches `expr` in the general case.
pub(super) fn get_optimized_matcher(
    re_match: impl Fn(&[u8]) -> bool + Send + Sync + 'static,
    expr: &str,
) -> (Matcher, Vec<u8>, u64) {
    let sre = syntax::parse(expr, flags::PERL)
        .unwrap_or_else(|e| panicf!("BUG: unexpected error when parsing verified expr={expr:?}: {e}"));
    let mut sre = &sre;
    // Remove parenthesis from expr, i.e. '(expr) -> expr'
    while sre.op == Op::Capture && !is_dot_star(sre) && !is_dot_plus(sre) {
        sre = &sre.sub[0];
    }

    if let Some(optimized) = get_simple_matcher(sre) {
        return optimized;
    }
    // Verify that the string matches all the literals found in the regexp before applying the regexp.
    // This should optimize the case when the regexp doesn't match the string.
    let (mut literals, mut suffix) = (Vec::new(), Vec::new());
    if sre.op == Op::Concat {
        literals = sre.sub.iter().filter_map(get_literal).collect();
        if sre.sub.last().is_some_and(is_literal) {
            suffix = literals.pop().unwrap_or_default();
        }
    }
    let re = Box::new(FastStringMatcher::<[u8]>::new(move |b: &[u8]| re_match(b)));
    (Matcher::Regexp { suffix: suffix.clone(), literals, re }, suffix, RE_MATCH_COST)
}

fn get_simple_matcher(sre: &Regexp) -> Option<(Matcher, Vec<u8>, u64)> {
    /// Returns the minimum length of the match for `.*` and `.+`.
    fn min_len(sre: &Regexp) -> Option<usize> {
        if is_dot_star(sre) {
            return Some(0);
        }
        is_dot_plus(sre).then_some(1)
    }

    match min_len(sre) {
        Some(0) => return Some((Matcher::Any, Vec::new(), FULL_MATCH_COST)),
        Some(_) => return Some((Matcher::NonEmpty, Vec::new(), FULL_MATCH_COST)),
        None => {}
    }
    if let Some(literal) = get_literal(sre) {
        return Some((Matcher::OrValues(vec![literal.clone()]), literal, LITERAL_MATCH_COST));
    }
    if sre.op != Op::Concat {
        return None;
    }
    match &sre.sub[..] {
        [a, b] => {
            if let (Some(prefix), Some(min_tail)) = (get_literal(a), min_len(b)) {
                return Some((Matcher::Prefix { prefix, min_tail }, Vec::new(), PREFIX_MATCH_COST));
            }
            let (min_head, suffix) = (min_len(a)?, get_literal(b)?);
            Some((Matcher::Suffix { suffix: suffix.clone(), min_head }, suffix, SUFFIX_MATCH_COST))
        }
        [a, b, c] => {
            let (min_head, middle, min_tail) = (min_len(a)?, get_literal(b)?, min_len(c)?);
            Some((Matcher::Middle { middle, min_head, min_tail }, Vec::new(), MIDDLE_MATCH_COST))
        }
        _ => None,
    }
}

fn is_any_char(sre: &Regexp) -> bool {
    matches!(sre.op, Op::AnyCharNotNL | Op::AnyChar)
}

fn is_dot_star(sre: &Regexp) -> bool {
    match sre.op {
        Op::Capture => is_dot_star(&sre.sub[0]),
        Op::Alternate => {
            // `.+|^$` is a special case. It must be converted into `.*`
            sre.sub.iter().any(is_dot_star)
                || (sre.sub.iter().any(is_dot_plus) && sre.sub.iter().any(|sub| sub.op == Op::EmptyMatch))
        }
        Op::Star => is_any_char(&sre.sub[0]),
        _ => false,
    }
}

fn is_dot_plus(sre: &Regexp) -> bool {
    match sre.op {
        Op::Capture => is_dot_plus(&sre.sub[0]),
        Op::Alternate => sre.sub.iter().any(is_dot_plus),
        Op::Plus => is_any_char(&sre.sub[0]),
        _ => false,
    }
}

fn is_literal(sre: &Regexp) -> bool {
    match sre.op {
        Op::Capture => is_literal(&sre.sub[0]),
        _ => sre.op == Op::Literal && sre.flags & flags::FOLD_CASE == 0,
    }
}

fn get_literal(sre: &Regexp) -> Option<Vec<u8>> {
    if !is_literal(sre) {
        return None;
    }
    let mut sre = sre;
    while sre.op == Op::Capture {
        sre = &sre.sub[0];
    }
    let to_char = |&rune: &u32| char::from_u32(rune).unwrap_or(char::REPLACEMENT_CHARACTER);
    Some(sre.rune.iter().map(to_char).collect::<String>().into_bytes())
}
