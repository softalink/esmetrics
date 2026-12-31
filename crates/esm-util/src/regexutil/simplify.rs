//! `regexutil.go`: extraction of literal prefixes and "or" values from regexps.
use super::syntax::{self, Op, Regexp, flags};

/// The maximum number of "or" values; a regexp is cheaper above it.
const MAX_OR_VALUES: usize = 100;

/// Removes `^` at the start of `expr` and `$` at the end of it.
pub fn remove_start_end_anchors(mut expr: &str) -> &str {
    while let Some(rest) = expr.strip_prefix('^') {
        expr = rest;
    }
    while expr.ends_with('$') && !expr.ends_with("\\$") {
        expr = &expr[..expr.len() - 1];
    }
    expr
}

/// Returns "or" values of the given regexp.
///
/// It returns `["bar", "foo"]` for `foo|bar`, `["foo"]` for `foo`, `[""]` for an empty regexp and
/// an empty list if "or" values cannot be extracted.
pub fn get_or_values_regex(expr: &str) -> Vec<String> {
    or_values_regex(expr, true)
}

/// Like [`get_or_values_regex`], but ignores the anchors at the start and the end of `expr`.
pub fn get_or_values_prom_regex(expr: &str) -> Vec<String> {
    or_values_regex(remove_start_end_anchors(expr), false)
}

fn or_values_regex(expr: &str, keep_anchors: bool) -> Vec<String> {
    let (prefix, tail) = simplify(expr, keep_anchors);
    if tail.is_empty() {
        return vec![prefix];
    }
    let Ok(sre) = parse_regexp(&tail) else {
        return Vec::new();
    };
    let mut values = or_values(&sre).unwrap_or_default();
    // Sorted values make index seeks faster.
    values.sort_unstable();
    if !prefix.is_empty() {
        for v in &mut values {
            v.insert_str(0, &prefix);
        }
    }
    values
}

fn rune_to_string(runes: &[u32]) -> String {
    runes.iter().map(|&r| char::from_u32(r).unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
}

/// Returns `None` if the regexp isn't a finite set of strings of a reasonable size.
pub(super) fn or_values(sre: &Regexp) -> Option<Vec<String>> {
    match sre.op {
        Op::Capture => or_values(&sre.sub[0]),
        Op::Literal => Some(vec![get_literal(sre)?]),
        Op::EmptyMatch => Some(vec![String::new()]),
        Op::Alternate => alternate_or_values(&sre.sub),
        Op::CharClass => {
            let mut a = Vec::new();
            for p in sre.rune.as_chunks::<2>().0.iter() {
                for r in p[0]..=p[1] {
                    a.push(rune_to_string(&[r]));
                    if a.len() > MAX_OR_VALUES {
                        return None;
                    }
                }
            }
            Some(a)
        }
        Op::Concat => concat_or_values(&sre.sub),
        _ => None,
    }
}

fn alternate_or_values(subs: &[Regexp]) -> Option<Vec<String>> {
    let mut a = Vec::with_capacity(subs.len());
    for sub in subs {
        let ca = or_values(sub).filter(|ca| !ca.is_empty())?;
        a.extend(ca);
        if a.len() > MAX_OR_VALUES {
            return None;
        }
    }
    Some(a)
}

/// Go recurses once per item. This is a loop, since there may be any number of items.
fn concat_or_values(subs: &[Regexp]) -> Option<Vec<String>> {
    let mut a = vec![String::new()];
    for sub in subs {
        let suffixes = or_values(sub).filter(|s| !s.is_empty())?;
        if a.len() * suffixes.len() > MAX_OR_VALUES {
            return None;
        }
        if let [suffix] = &suffixes[..] {
            a.iter_mut().for_each(|prefix| prefix.push_str(suffix));
        } else {
            a = a.iter().flat_map(|prefix| suffixes.iter().map(move |s| format!("{prefix}{s}"))).collect();
        }
    }
    Some(a)
}

/// Returns the string of a case-sensitive literal.
pub(super) fn get_literal(sre: &Regexp) -> Option<String> {
    match sre.op {
        Op::Capture => get_literal(&sre.sub[0]),
        Op::Literal if sre.flags & flags::FOLD_CASE == 0 => Some(rune_to_string(&sre.rune)),
        _ => None,
    }
}

/// Simplifies the given regexp and returns its plaintext prefix and the remaining regexp without
/// capturing parens.
pub fn simplify_regex(expr: &str) -> (String, String) {
    let (prefix, mut suffix) = simplify(expr, true);
    let Ok(mut sre) = parse_regexp(&suffix) else {
        esm_runtime::panicf!("BUG: cannot parse already verified regexp {suffix:?}");
    };
    if is_dot_op(&sre, Op::Star) {
        return (prefix, String::new());
    }
    if sre.op == Op::Concat {
        // Drop .* at the start if there is no prefix, and at the end.
        if prefix.is_empty() {
            let n = sre.sub.iter().take_while(|s| is_dot_op(s, Op::Star)).count();
            sre.sub.drain(..n);
        }
        while sre.sub.last().is_some_and(|s| is_dot_op(s, Op::Star)) {
            sre.sub.pop();
        }
        if sre.sub.is_empty() {
            return (prefix, String::new());
        }
        suffix = sre.to_string();
    }
    (prefix, suffix)
}

/// Simplifies a Prometheus-like regexp: like [`simplify_regex`], but drops the `^` and `$` anchors.
///
/// The capturing parens are removed, so it cannot be used when they are necessary.
pub fn simplify_prom_regex(expr: &str) -> (String, String) {
    simplify(expr, false)
}

fn simplify(expr: &str, keep_anchors: bool) -> (String, String) {
    let Ok(sre) = parse_regexp(expr) else {
        // Cannot parse the regexp. Return it all as the prefix.
        return (expr.to_owned(), String::new());
    };
    let Some(mut sre) = simplify_regexp(sre, keep_anchors, keep_anchors) else {
        // The regexp is valid but cannot be simplified. Return it all as the suffix.
        return (String::new(), expr.to_owned());
    };
    if sre.op == Op::EmptyMatch {
        return (String::new(), String::new());
    }
    if let Some(v) = get_literal(&sre) {
        return (v, String::new());
    }
    let mut prefix = String::new();
    if sre.op == Op::Concat
        && let Some(literal) = get_literal(&sre.sub[0])
        // ^, \b and \B depend on the previous char, so such a regexp cannot be matched without
        // the prefix.
        && !has_prev_char_assertion(&sre.sub[1..])
    {
        prefix = literal;
        sre.sub.remove(0);
        if sre.sub.is_empty() {
            return (prefix, String::new());
        }
        if let Some(simplified) = simplify_regexp(sre.clone(), true, keep_anchors) {
            sre = simplified;
        }
    }
    let printed = sre.to_string();
    let s = printed.replace("(?:)", "").replace("(?s:.)", ".").replace("(?m:$)", "$");
    // The textual cleanup can break an escaped `\(?:` followed by `)`, on which Go panics. Keep the
    // printed form then, since a query must not abort the process.
    if parse_regexp(&s).is_err() {
        return (prefix, printed);
    }
    (prefix, s)
}

fn has_prev_char_assertion(subs: &[Regexp]) -> bool {
    subs.iter().any(|sub| {
        matches!(sub.op, Op::BeginLine | Op::BeginText | Op::WordBoundary | Op::NoWordBoundary)
            || has_prev_char_assertion(&sub.sub)
    })
}

/// Simplifies until the string form stops changing. Returns `None` if a simplified form exceeds the
/// parser limits.
fn simplify_regexp(mut sre: Regexp, keep_begin_op: bool, keep_end_op: bool) -> Option<Regexp> {
    let mut s = sre.to_string();
    loop {
        sre = simplify_ext(sre, keep_begin_op, keep_end_op).simplify();
        if (!keep_begin_op && sre.op == Op::BeginText) || (!keep_end_op && sre.op == Op::EndText) {
            sre = Regexp::new(Op::EmptyMatch);
        }
        let s_new = sre.to_string();
        if s_new == s {
            return Some(sre);
        }
        sre = parse_regexp(&s_new).ok()?;
        s = s_new;
    }
}

/// Removes captures, empty matches and the unneeded anchors. An `EmptyMatch` result means that
/// nothing is left.
fn simplify_ext(mut sre: Regexp, keep_begin_op: bool, keep_end_op: bool) -> Regexp {
    match sre.op {
        Op::Capture | Op::Star | Op::Plus | Op::Quest | Op::Repeat => {
            // Captures become non-capturing alternations of one item.
            if sre.op == Op::Capture {
                sre.op = Op::Alternate;
            }
            let sub = simplify_ext(sre.sub.remove(0), keep_begin_op, keep_end_op);
            if sub.op == Op::EmptyMatch {
                return sub;
            }
            sre.sub.insert(0, sub);
            sre
        }
        // Empty items of an alternation must be kept.
        Op::Alternate => {
            sre.sub = sre.sub.into_iter().map(|sub| simplify_ext(sub, keep_begin_op, keep_end_op)).collect();
            sre
        }
        Op::Concat => {
            let n = sre.sub.len();
            let mut subs = Vec::with_capacity(n);
            for (i, sub) in sre.sub.drain(..).enumerate() {
                let sub = simplify_ext(sub, keep_begin_op || !subs.is_empty(), keep_end_op || i + 1 < n);
                if sub.op != Op::EmptyMatch {
                    subs.push(sub);
                }
            }
            // Remove the anchors at the ends, since they will be added later.
            if !keep_begin_op {
                let n = subs.iter().take_while(|s| s.op == Op::BeginText).count();
                subs.drain(..n);
            }
            if !keep_end_op {
                while subs.last().is_some_and(|s| s.op == Op::EndText) {
                    subs.pop();
                }
            }
            match subs.len() {
                0 => Regexp::new(Op::EmptyMatch),
                1 => subs.remove(0),
                _ => {
                    sre.sub = subs;
                    sre
                }
            }
        }
        Op::EmptyMatch => Regexp::new(Op::EmptyMatch),
        _ => sre,
    }
}

/// Returns `foo` for `.*foo.*` if `op` is `Star` (or for `.+foo.+` with `Plus`), otherwise "".
pub(super) fn get_substring_literal(sre: &Regexp, op: Op) -> String {
    if sre.op != Op::Concat || sre.sub.len() != 3 || !is_dot_op(&sre.sub[0], op) || !is_dot_op(&sre.sub[2], op) {
        return String::new();
    }
    get_literal(&sre.sub[1]).unwrap_or_default()
}

pub(super) fn is_dot_op(sre: &Regexp, op: Op) -> bool {
    sre.op == op && sre.sub[0].op == Op::AnyChar
}

pub(super) fn parse_regexp(expr: &str) -> Result<Regexp, syntax::Error> {
    syntax::parse(expr, flags::PERL | flags::DOT_NL)
}

#[cfg(test)]
mod tests;
