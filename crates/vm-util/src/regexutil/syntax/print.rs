//! `Regexp.String()`.
use std::collections::HashMap;
use std::fmt::Write;

use super::class::{covers, intersects};
use super::unicode::{MAX_FOLD, MAX_RUNE, MIN_FOLD, fold_range, is_print, simple_fold};
use super::{Op, Regexp, flags};

const FLAG_I: u16 = 1 << 0;
const FLAG_M: u16 = 1 << 1;
const FLAG_S: u16 = 1 << 2;
/// `)`
const FLAG_OFF: u16 = 1 << 3;
/// `(?:`
const FLAG_PREC: u16 = 1 << 4;
/// `FLAG_I << NEG_SHIFT` is `(?-i:`.
const NEG_SHIFT: u16 = 5;

/// The flags to print around subexpressions, keyed by node address.
type PrintFlags = HashMap<*const Regexp, u16>;

/// Calculates the flags which must be and can't be active around `re`, recording the flags to print
/// around its subexpressions.
fn calc_flags(re: &Regexp, fm: &mut PrintFlags) -> (u16, u16) {
    match re.op {
        Op::Literal => {
            let sensitive = re.rune.iter().any(|&r| (MIN_FOLD..=MAX_FOLD).contains(&r) && simple_fold(r) != r);
            match (sensitive, re.flags & flags::FOLD_CASE != 0) {
                (false, _) => (0, 0),
                (true, true) => (FLAG_I, 0),
                (true, false) => (0, FLAG_I),
            }
        }
        // (?i) has been compiled out of fold-sensitive classes.
        Op::CharClass => {
            if is_closed_under_folding(&re.rune) {
                (0, 0)
            } else {
                (0, FLAG_I)
            }
        }
        Op::AnyCharNotNL => (0, FLAG_S),
        Op::AnyChar => (FLAG_S, 0),
        Op::BeginLine | Op::EndLine => (FLAG_M, 0),
        Op::EndText if re.flags & flags::WAS_DOLLAR != 0 => (0, FLAG_M),
        Op::Capture | Op::Star | Op::Plus | Op::Quest | Op::Repeat => calc_flags(&re.sub[0], fm),
        Op::Concat | Op::Alternate => {
            // Gather must and cant of the subexpressions. On a conflict, wrap the previous span
            // into its flags and start over.
            let (mut must, mut cant, mut all_cant) = (0, 0, 0);
            let (mut start, mut last, mut did) = (0, 0, false);
            for (i, sub) in re.sub.iter().enumerate() {
                let (sub_must, sub_cant) = calc_flags(sub, fm);
                if must & sub_cant != 0 || sub_must & cant != 0 {
                    if must != 0 {
                        add_span(&re.sub[start], &re.sub[last], must, fm);
                    }
                    must = 0;
                    cant = 0;
                    start = i;
                    did = true;
                }
                must |= sub_must;
                cant |= sub_cant;
                all_cant |= sub_cant;
                if sub_must != 0 {
                    last = i;
                }
                if must == 0 && start == i {
                    start += 1;
                }
            }
            if !did {
                return (must, cant);
            }
            if must != 0 {
                add_span(&re.sub[start], &re.sub[last], must, fm);
            }
            (0, all_cant)
        }
        _ => (0, 0),
    }
}

/// Reports whether the class contains all the case folding equivalents of its runes.
fn is_closed_under_folding(class: &[u32]) -> bool {
    // A set is closed iff its complement is, so fold the smaller side: negated classes are huge.
    let (mut inside, mut outside) = (Vec::new(), Vec::new());
    let mut next = MIN_FOLD;
    for p in class.as_chunks::<2>().0.iter() {
        let (lo, hi) = (MIN_FOLD.max(p[0]), MAX_FOLD.min(p[1]));
        if lo <= hi {
            if next < lo {
                outside.push((next, lo - 1));
            }
            inside.push((lo, hi));
            next = hi + 1;
        }
    }
    if next <= MAX_FOLD {
        outside.push((next, MAX_FOLD));
    }
    let size = |ranges: &[(u32, u32)]| ranges.iter().map(|(lo, hi)| hi - lo + 1).sum::<u32>();
    let complement = size(&outside) < size(&inside);
    let side = if complement { outside } else { inside };
    side.iter()
        .flat_map(|&(lo, hi)| fold_range(lo, hi))
        .all(|(lo, hi)| if complement { !intersects(class, lo, hi) } else { covers(class, lo, hi) })
}

fn add_span(start: &Regexp, last: &Regexp, f: u16, fm: &mut PrintFlags) {
    fm.insert(std::ptr::from_ref(start), f);
    *fm.entry(std::ptr::from_ref(last)).or_default() |= FLAG_OFF;
}

fn flags_of(fm: &PrintFlags, re: &Regexp) -> u16 {
    fm.get(&std::ptr::from_ref(re)).copied().unwrap_or(0)
}

fn write_regexp(b: &mut String, re: &Regexp, mut f: u16, fm: &PrintFlags) {
    f |= flags_of(fm, re);
    if f & FLAG_PREC != 0 && f & !(FLAG_OFF | FLAG_PREC) != 0 && f & FLAG_OFF != 0 {
        // FLAG_PREC is redundant with other flags being added and terminated.
        f &= !FLAG_PREC;
    }
    if f & !(FLAG_OFF | FLAG_PREC) != 0 {
        b.push_str("(?");
        for (bit, c) in [(FLAG_I, 'i'), (FLAG_M, 'm'), (FLAG_S, 's')] {
            if f & bit != 0 {
                b.push(c);
            }
        }
        if f & ((FLAG_M | FLAG_S) << NEG_SHIFT) != 0 {
            b.push('-');
            for (bit, c) in [(FLAG_M, 'm'), (FLAG_S, 's')] {
                if f & (bit << NEG_SHIFT) != 0 {
                    b.push(c);
                }
            }
        }
        b.push(':');
    }
    if f & FLAG_PREC != 0 {
        b.push_str("(?:");
    }
    write_body(b, re, fm);
    if f & FLAG_PREC != 0 {
        b.push(')');
    }
    if f & FLAG_OFF != 0 {
        b.push(')');
    }
}

fn write_body(b: &mut String, re: &Regexp, fm: &PrintFlags) {
    match re.op {
        Op::NoMatch => b.push_str(r"[^\x00-\x{10FFFF}]"),
        Op::EmptyMatch => b.push_str("(?:)"),
        Op::Literal => re.rune.iter().for_each(|&r| escape(b, r, false)),
        Op::CharClass => write_class(b, &re.rune),
        Op::AnyCharNotNL | Op::AnyChar => b.push('.'),
        Op::BeginLine => b.push('^'),
        Op::EndLine => b.push('$'),
        Op::BeginText => b.push_str(r"\A"),
        Op::EndText => b.push_str(if re.flags & flags::WAS_DOLLAR != 0 { "$" } else { r"\z" }),
        Op::WordBoundary => b.push_str(r"\b"),
        Op::NoWordBoundary => b.push_str(r"\B"),
        Op::Capture => {
            if re.name.is_empty() {
                b.push('(');
            } else {
                // Writing to a String cannot fail.
                let _ = write!(b, "(?P<{}>", re.name);
            }
            let sub = &re.sub[0];
            if sub.op != Op::EmptyMatch {
                write_regexp(b, sub, flags_of(fm, sub), fm);
            }
            b.push(')');
        }
        Op::Star | Op::Plus | Op::Quest | Op::Repeat => write_repetition(b, re, fm),
        Op::Concat => {
            for sub in &re.sub {
                write_regexp(b, sub, if sub.op == Op::Alternate { FLAG_PREC } else { 0 }, fm);
            }
        }
        Op::Alternate => {
            for (i, sub) in re.sub.iter().enumerate() {
                if i > 0 {
                    b.push('|');
                }
                write_regexp(b, sub, 0, fm);
            }
        }
        Op::LeftParen | Op::VerticalBar => b.push_str("<invalid op>"),
    }
}

fn write_repetition(b: &mut String, re: &Regexp, fm: &PrintFlags) {
    let sub = &re.sub[0];
    let prec = sub.op > Op::Capture || (sub.op == Op::Literal && sub.rune.len() > 1);
    write_regexp(b, sub, if prec { FLAG_PREC } else { 0 }, fm);
    match re.op {
        Op::Star => b.push('*'),
        Op::Plus => b.push('+'),
        Op::Quest => b.push('?'),
        _ => {
            let _ = write!(b, "{{{}", re.min);
            if re.max != re.min {
                b.push(',');
                if re.max >= 0 {
                    let _ = write!(b, "{}", re.max);
                }
            }
            b.push('}');
        }
    }
    if re.flags & flags::NON_GREEDY != 0 {
        b.push('?');
    }
}

fn write_class(b: &mut String, r: &[u32]) {
    let range = |b: &mut String, lo: u32, hi: u32| {
        escape(b, lo, lo == u32::from('-'));
        if lo != hi {
            if hi != lo + 1 {
                b.push('-');
            }
            escape(b, hi, hi == u32::from('-'));
        }
    };
    b.push('[');
    if r.is_empty() {
        b.push_str(r"^\x00-\x{10FFFF}");
    } else if r.len() > 2 && r[0] == 0 && r[r.len() - 1] == MAX_RUNE {
        // Contains 0 and MaxRune: probably a negated class, so print the gaps.
        b.push('^');
        for gap in r[1..r.len() - 1].as_chunks::<2>().0.iter() {
            range(b, gap[0] + 1, gap[1] - 1);
        }
    } else {
        for p in r.as_chunks::<2>().0.iter() {
            range(b, p[0], p[1]);
        }
    }
    b.push(']');
}

fn escape(b: &mut String, r: u32, force: bool) {
    // Surrogates aren't printable, so printable runes are chars.
    if is_print(r)
        && let Some(c) = char::from_u32(r)
    {
        if force || r"\.+*?()|[]{}^$".contains(c) {
            b.push('\\');
        }
        b.push(c);
        return;
    }
    match r {
        7 => b.push_str(r"\a"),
        12 => b.push_str(r"\f"),
        10 => b.push_str(r"\n"),
        13 => b.push_str(r"\r"),
        9 => b.push_str(r"\t"),
        11 => b.push_str(r"\v"),
        0..0x100 => {
            let _ = write!(b, r"\x{r:02x}");
        }
        _ => {
            let _ = write!(b, r"\x{{{r:x}}}");
        }
    }
}

impl std::fmt::Display for Regexp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut fm = PrintFlags::new();
        let (mut must, cant) = calc_flags(self, &mut fm);
        must |= (cant & !FLAG_I) << NEG_SHIFT;
        if must != 0 {
            must |= FLAG_OFF;
        }
        let mut b = String::new();
        write_regexp(&mut b, self, must, &fm);
        f.write_str(&b)
    }
}
