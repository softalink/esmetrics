//! Character classes: vectors of `lo, hi` rune pairs.
use super::unicode::{MAX_FOLD, MAX_RUNE, MIN_FOLD, fold_range};

/// Sorts the ranges and merges the overlapping and abutting ones.
pub(super) fn clean_class(r: &mut Vec<u32>) {
    let mut pairs: Vec<(u32, u32)> = r.as_chunks::<2>().0.iter().map(|p| (p[0], p[1])).collect();
    // By lo ascending, hi descending to break ties.
    pairs.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    r.clear();
    for (lo, hi) in pairs {
        match r.last_mut() {
            Some(last) if lo <= last.saturating_add(1) => *last = hi.max(*last),
            _ => r.extend([lo, hi]),
        }
    }
}

/// Reports whether the chars of `lo-hi` are all in the cleaned class. Surrogates are ignored, since
/// a folding closure never contains them.
pub(super) fn covers(class: &[u32], lo: u32, hi: u32) -> bool {
    // The number of bounds below `lo`: odd if `lo` is inside a range.
    let i = class.partition_point(|&bound| bound < lo);
    let start = if i % 2 == 1 { i - 1 } else { i };
    class.get(start).is_some_and(|&l| l <= lo) && class.get(start + 1).is_some_and(|&h| hi <= h)
}

/// Reports whether any rune of `lo-hi` is in the cleaned class.
pub(super) fn intersects(class: &[u32], lo: u32, hi: u32) -> bool {
    let i = class.partition_point(|&bound| bound < lo);
    i % 2 == 1 || class.get(i).is_some_and(|&bound| bound <= hi)
}

pub(super) fn append_range(r: &mut Vec<u32>, lo: u32, hi: u32) {
    // Expand one of the last two ranges if it overlaps or abuts; checking two helps when appending
    // case-folded alphabets.
    let n = r.len();
    for i in [2, 4] {
        if n >= i {
            let (rlo, rhi) = (r[n - i], r[n - i + 1]);
            if lo <= rhi.saturating_add(1) && rlo <= hi.saturating_add(1) {
                r[n - i] = lo.min(rlo);
                r[n - i + 1] = hi.max(rhi);
                return;
            }
        }
    }
    r.extend([lo, hi]);
}

/// Appends the range and its case folding equivalents.
pub(super) fn append_folded_range(r: &mut Vec<u32>, lo: u32, hi: u32) {
    append_range(r, lo, hi);
    if (lo <= MIN_FOLD && hi >= MAX_FOLD) || hi < MIN_FOLD || lo > MAX_FOLD {
        return;
    }
    for (lo, hi) in fold_range(lo.max(MIN_FOLD), hi.min(MAX_FOLD)) {
        append_range(r, lo, hi);
    }
}

pub(super) fn append_class(r: &mut Vec<u32>, x: &[u32]) {
    for p in x.as_chunks::<2>().0.iter() {
        append_range(r, p[0], p[1]);
    }
}

pub(super) fn append_folded_class(r: &mut Vec<u32>, x: &[u32]) {
    for p in x.as_chunks::<2>().0.iter() {
        append_folded_range(r, p[0], p[1]);
    }
}

/// Appends the negation of the cleaned class `x`.
pub(super) fn append_negated_class(r: &mut Vec<u32>, x: &[u32]) {
    let mut next_lo = 0;
    for p in x.as_chunks::<2>().0.iter() {
        if next_lo < p[0] {
            append_range(r, next_lo, p[0] - 1);
        }
        next_lo = p[1] + 1;
    }
    if next_lo <= MAX_RUNE {
        append_range(r, next_lo, MAX_RUNE);
    }
}

/// Negates the cleaned class in place.
pub(super) fn negate_class(r: &mut Vec<u32>) {
    let mut negated = Vec::with_capacity(r.len() + 2);
    append_negated_class(&mut negated, r);
    *r = negated;
}

const DIGIT: &[u32] = &[0x30, 0x39];
const PERL_SPACE: &[u32] = &[0x9, 0xa, 0xc, 0xd, 0x20, 0x20];
const WORD: &[u32] = &[0x30, 0x39, 0x41, 0x5a, 0x5f, 0x5f, 0x61, 0x7a];

/// Returns the sign and the class of a Perl escape such as `\d`.
pub(super) fn perl_group(c: u8) -> Option<(bool, &'static [u32])> {
    let class = match c.to_ascii_lowercase() {
        b'd' => DIGIT,
        b's' => PERL_SPACE,
        b'w' => WORD,
        _ => return None,
    };
    Some((c.is_ascii_uppercase(), class))
}

/// Returns the class of a POSIX name such as `alnum`.
pub(super) fn posix_group(name: &str) -> Option<&'static [u32]> {
    Some(match name {
        "alnum" => &[0x30, 0x39, 0x41, 0x5a, 0x61, 0x7a],
        "alpha" => &[0x41, 0x5a, 0x61, 0x7a],
        "ascii" => &[0x0, 0x7f],
        "blank" => &[0x9, 0x9, 0x20, 0x20],
        "cntrl" => &[0x0, 0x1f, 0x7f, 0x7f],
        "digit" => DIGIT,
        "graph" => &[0x21, 0x7e],
        "lower" => &[0x61, 0x7a],
        "print" => &[0x20, 0x7e],
        "punct" => &[0x21, 0x2f, 0x3a, 0x40, 0x5b, 0x60, 0x7b, 0x7e],
        "space" => &[0x9, 0xd, 0x20, 0x20],
        "upper" => &[0x41, 0x5a],
        "word" => WORD,
        "xdigit" => &[0x30, 0x39, 0x41, 0x46, 0x61, 0x66],
        _ => return None,
    })
}
