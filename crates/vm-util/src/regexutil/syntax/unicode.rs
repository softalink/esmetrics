//! Unicode tables of Go's `unicode` package, taken from `regex-syntax`.
use std::sync::LazyLock;

use regex_syntax::hir::{Class, ClassUnicode, ClassUnicodeRange, HirKind};

pub(super) const MAX_RUNE: u32 = 0x10FFFF;

/// The minimum and maximum runes involved in case folding.
pub(super) const MIN_FOLD: u32 = 0x41;
pub(super) const MAX_FOLD: u32 = 0x1e943;

fn ranges_of(pattern: &str) -> Option<Vec<(u32, u32)>> {
    let hir = regex_syntax::Parser::new().parse(pattern).ok()?;
    match hir.into_kind() {
        HirKind::Class(Class::Unicode(c)) => {
            Some(c.ranges().iter().map(|r| (u32::from(r.start()), u32::from(r.end()))).collect())
        }
        // A class with a single char is simplified into a literal.
        HirKind::Literal(l) => {
            let c = u32::from(std::str::from_utf8(&l.0).ok()?.chars().next()?);
            Some(vec![(c, c)])
        }
        _ => None,
    }
}

static PRINTABLE: LazyLock<Vec<(u32, u32)>> =
    LazyLock::new(|| ranges_of(r"[\p{L}\p{M}\p{N}\p{P}\p{S}\x20]").expect("valid class"));

/// Go's `unicode.IsPrint`.
pub(super) fn is_print(r: u32) -> bool {
    if r < 0x80 {
        return (0x20..0x7f).contains(&r);
    }
    PRINTABLE
        .binary_search_by(|&(lo, hi)| {
            if hi < r {
                std::cmp::Ordering::Less
            } else if lo > r {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// Returns `lo-hi` together with all the case folding equivalents, as sorted disjoint ranges.
pub(in crate::regexutil) fn fold_range(lo: u32, hi: u32) -> Vec<(u32, u32)> {
    // Surrogates aren't chars and don't fold.
    let parts = [(lo, hi.min(0xD7FF)), (lo.max(0xE000), hi)];
    let ranges = parts
        .iter()
        .filter(|(lo, hi)| lo <= hi)
        .filter_map(|&(lo, hi)| Some(ClassUnicodeRange::new(char::from_u32(lo)?, char::from_u32(hi)?)));
    let mut class = ClassUnicode::new(ranges);
    class.case_fold_simple();
    class.ranges().iter().map(|r| (u32::from(r.start()), u32::from(r.end()))).collect()
}

/// The smallest rune fold-equivalent to `r`.
pub(super) fn min_fold_rune(r: u32) -> u32 {
    if !(MIN_FOLD..=MAX_FOLD).contains(&r) {
        return r;
    }
    fold_range(r, r).first().map_or(r, |f| f.0)
}

/// Go's `unicode.SimpleFold`: the next rune of the folding orbit of `r`, wrapping around.
pub(super) fn simple_fold(r: u32) -> u32 {
    if !(MIN_FOLD..=MAX_FOLD).contains(&r) {
        return r;
    }
    let orbit = fold_range(r, r);
    let next = orbit.iter().find(|&&(_, hi)| hi > r).map(|&(lo, _)| lo.max(r + 1));
    next.or_else(|| orbit.first().map(|f| f.0)).unwrap_or(r)
}

pub(super) struct Table {
    pub(super) ranges: Vec<(u32, u32)>,
    pub(super) negate: bool,
}

/// Returns the table of a `\p{name}` group. Names are matched ignoring case, spaces, `_` and `-`.
pub(super) fn unicode_table(name: &str) -> Option<Table> {
    // Only letters, digits and separators, so `name` cannot change the meaning of the pattern.
    if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || b"_- ".contains(&c)) {
        return None;
    }
    let canonical: String = name.chars().filter(|c| !"_- ".contains(*c)).map(|c| c.to_ascii_lowercase()).collect();
    let ranges = match canonical.as_str() {
        "any" => vec![(0, MAX_RUNE)],
        "ascii" => vec![(0, 0x7f)],
        "assigned" => return Some(Table { ranges: ranges_of(r"\p{Cn}")?, negate: true }),
        "cs" | "surrogate" => vec![(0xD800, 0xDFFF)],
        "c" | "other" => {
            let mut ranges = ranges_of(r"[\p{Cc}\p{Cf}\p{Co}\p{Cn}]")?;
            ranges.push((0xD800, 0xDFFF));
            ranges.sort_unstable();
            ranges
        }
        "lc" => ranges_of(r"[\p{Lu}\p{Ll}\p{Lt}]")?,
        _ => ranges_of(&format!(r"\p{{gc={canonical}}}")).or_else(|| ranges_of(&format!(r"\p{{sc={canonical}}}")))?,
    };
    Some(Table { ranges, negate: false })
}
