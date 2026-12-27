//! Parsing of escapes, repeats, flags and character classes.
use super::*;
use crate::regexutil::syntax::unicode::{Table, unicode_table};

/// Parses a decimal integer without leading zeros; -1 if it is too big.
fn parse_int(s: &str) -> Option<(i32, &str)> {
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    if n == 0 || (n >= 2 && s.starts_with('0')) {
        return None;
    }
    let mut v: i32 = 0;
    for c in s[..n].bytes() {
        if v >= 100_000_000 {
            v = -1;
            break;
        }
        v = v * 10 + i32::from(c - b'0');
    }
    Some((v, &s[n..]))
}

/// Parses `{min}`, `{min,}` or `{min,max}`. Too big values are returned as `min == -1`.
pub(super) fn parse_repeat(s: &str) -> Option<(i32, i32, &str)> {
    let (mut min, mut s) = parse_int(s.strip_prefix('{')?)?;
    let max = match s.strip_prefix(',') {
        None => min,
        Some(rest) => {
            s = rest;
            if s.starts_with('}') {
                -1
            } else {
                let (max, rest) = parse_int(s)?;
                s = rest;
                if max < 0 {
                    min = -1;
                }
                max
            }
        }
    };
    Some((min, max, s.strip_prefix('}')?))
}

/// Parses the escape sequence at the beginning of `s`.
pub(super) fn parse_escape(s: &str) -> Result<(u32, &str), Error> {
    let mut it = s[1..].chars();
    let Some(c) = it.next() else {
        return err(ERR_TRAILING_BACKSLASH, "");
    };
    let invalid = |rest: &str| err(ERR_INVALID_ESCAPE, &s[..s.len() - rest.len()]);
    let octal = |t: &str| t.bytes().next().is_some_and(|c| (b'0'..=b'7').contains(&c));
    match c {
        // Escaped non-word characters are always themselves.
        _ if c.is_ascii() && !c.is_ascii_alphanumeric() => Ok((u32::from(c), it.as_str())),
        // A single non-zero digit is a backreference, which isn't supported.
        '1'..='7' if !octal(it.as_str()) => invalid(it.as_str()),
        '0'..='7' => {
            let mut r = u32::from(c) - u32::from('0');
            let mut t = it.as_str();
            for _ in 1..3 {
                if !octal(t) {
                    break;
                }
                r = r * 8 + u32::from(t.as_bytes()[0] - b'0');
                t = &t[1..];
            }
            Ok((r, t))
        }
        'x' => {
            let Some(c) = it.next() else {
                return invalid(it.as_str());
            };
            if c == '{' {
                // Any number of hex digits in braces.
                let mut r: u32 = 0;
                let mut digits = 0;
                loop {
                    let Some(c) = it.next() else {
                        return invalid(it.as_str());
                    };
                    if c == '}' {
                        break;
                    }
                    let Some(v) = c.to_digit(16) else {
                        return invalid(it.as_str());
                    };
                    r = r * 16 + v;
                    if r > MAX_RUNE {
                        return invalid(it.as_str());
                    }
                    digits += 1;
                }
                return if digits == 0 { invalid(it.as_str()) } else { Ok((r, it.as_str())) };
            }
            // Two hex digits.
            let x = c.to_digit(16);
            let y = it.next().and_then(|c| c.to_digit(16));
            match (x, y) {
                (Some(x), Some(y)) => Ok((x * 16 + y, it.as_str())),
                _ => invalid(it.as_str()),
            }
        }
        'a' => Ok((7, it.as_str())),
        'f' => Ok((12, it.as_str())),
        'n' => Ok((10, it.as_str())),
        'r' => Ok((13, it.as_str())),
        't' => Ok((9, it.as_str())),
        'v' => Ok((11, it.as_str())),
        _ => invalid(it.as_str()),
    }
}

/// Parses a char of a character class.
fn parse_class_char<'s>(s: &'s str, whole_class: &str) -> Result<(u32, &'s str), Error> {
    match s.chars().next() {
        None => err(ERR_MISSING_BRACKET, whole_class),
        Some('\\') => parse_escape(s),
        Some(c) => Ok((u32::from(c), &s[c.len_utf8()..])),
    }
}

impl Parser<'_> {
    /// Parses flags or a non-capturing or named group such as `(?i)`, `(?:` or `(?P<name>`.
    pub(super) fn parse_perl_flags<'s>(&mut self, s: &'s str) -> Result<&'s str, Error> {
        let b = s.as_bytes();
        let starts_with_p = b.len() > 4 && &b[2..4] == b"P<";
        let starts_with_name = b.len() > 3 && b[2] == b'<';
        if starts_with_p || starts_with_name {
            let start = if starts_with_name { 3 } else { 4 };
            let Some(end) = s.find('>') else {
                return err(ERR_INVALID_NAMED_CAPTURE, s);
            };
            let name = &s[start..end];
            if name.is_empty() || !name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric()) {
                return err(ERR_INVALID_NAMED_CAPTURE, &s[..=end]);
            }
            self.num_cap += 1;
            let mut re = Regexp::new(Op::LeftParen);
            re.flags = self.flags;
            re.cap = self.num_cap;
            re.name = name.to_owned();
            self.push(re)?;
            return Ok(&s[end + 1..]);
        }

        let mut it = s[2..].chars();
        let mut fl = self.flags;
        let mut negated = false;
        let mut saw_flag = false;
        while let Some(c) = it.next() {
            let bit = match c {
                'i' => flags::FOLD_CASE,
                'm' => flags::ONE_LINE,
                's' => flags::DOT_NL,
                'U' => flags::NON_GREEDY,
                '-' if !negated => {
                    negated = true;
                    // Invert the flags, so that `|` turns into `& !` and vice versa.
                    fl = !fl;
                    saw_flag = false;
                    continue;
                }
                ':' | ')' => {
                    if negated {
                        if !saw_flag {
                            break;
                        }
                        fl = !fl;
                    }
                    if c == ':' {
                        self.op(Op::LeftParen)?;
                    }
                    self.flags = fl;
                    return Ok(it.as_str());
                }
                _ => break,
            };
            // `m` clears OneLine.
            if c == 'm' {
                fl &= !bit;
            } else {
                fl |= bit;
            }
            saw_flag = true;
        }
        err(ERR_INVALID_PERL_OP, &s[..s.len() - it.as_str().len()])
    }

    fn append_group(&self, r: &mut Vec<u32>, negated: bool, group: &[u32]) {
        let mut folded = Vec::new();
        let group = if self.flags & flags::FOLD_CASE == 0 {
            group
        } else {
            append_folded_class(&mut folded, group);
            clean_class(&mut folded);
            &folded
        };
        if negated {
            append_negated_class(r, group);
        } else {
            append_class(r, group);
        }
    }

    pub(super) fn parse_perl_class_escape<'s>(&self, s: &'s str, r: &mut Vec<u32>) -> Option<&'s str> {
        if self.flags & flags::PERL_X == 0 || !s.starts_with('\\') {
            return None;
        }
        let (negated, group) = perl_group(*s.as_bytes().get(1)?)?;
        self.append_group(r, negated, group);
        Some(&s[2..])
    }

    /// Parses `[:alnum:]`.
    fn parse_named_class<'s>(&self, s: &'s str, r: &mut Vec<u32>) -> Result<Option<&'s str>, Error> {
        let Some(body) = s.strip_prefix("[:") else {
            return Ok(None);
        };
        let Some(end) = body.find(":]") else {
            return Ok(None);
        };
        let (name, rest) = (&body[..end], &body[end + 2..]);
        let (negated, name) = name.strip_prefix('^').map_or((false, name), |n| (true, n));
        let Some(group) = posix_group(name) else {
            return err(ERR_INVALID_CHAR_RANGE, &s[..s.len() - rest.len()]);
        };
        self.append_group(r, negated, group);
        Ok(Some(rest))
    }

    /// Parses `\p{Han}`.
    pub(super) fn parse_unicode_class<'s>(&self, s: &'s str, r: &mut Vec<u32>) -> Result<Option<&'s str>, Error> {
        if self.flags & flags::UNICODE_GROUPS == 0 || !(s.starts_with(r"\p") || s.starts_with(r"\P")) {
            return Ok(None);
        }
        // Committed to parse or return an error.
        let mut negate = s.as_bytes()[1] == b'P';
        let mut it = s[2..].chars();
        let Some(c) = it.next() else {
            return err(ERR_INVALID_CHAR_RANGE, s);
        };
        let (seq, mut name, rest) = if c != '{' {
            let seq = &s[..s.len() - it.as_str().len()];
            (seq, &seq[2..], it.as_str())
        } else {
            let Some(end) = s.find('}') else {
                return err(ERR_INVALID_CHAR_RANGE, s);
            };
            (&s[..=end], &s[3..end], &s[end + 1..])
        };
        // \p{^Han} == \P{Han}
        if let Some(n) = name.strip_prefix('^') {
            negate = !negate;
            name = n;
        }
        let Some(Table { ranges, negate: table_negate }) = unicode_table(name) else {
            return err(ERR_INVALID_CHAR_RANGE, seq);
        };
        negate ^= table_negate;
        let mut table = Vec::with_capacity(ranges.len() * 2);
        for (lo, hi) in ranges {
            append_range(&mut table, lo, hi);
        }
        // Go has fold tables for the categories and scripts; folding the whole table is equivalent.
        if self.flags & flags::FOLD_CASE != 0 {
            let mut folded = Vec::new();
            append_folded_class(&mut folded, &table);
            table = folded;
        }
        clean_class(&mut table);
        if negate {
            append_negated_class(r, &table);
        } else {
            append_class(r, &table);
        }
        Ok(Some(rest))
    }

    /// Parses a `[...]` class and pushes it.
    pub(super) fn parse_class<'s>(&mut self, s: &'s str) -> Result<&'s str, Error> {
        let mut t = &s[1..];
        let mut re = Regexp::new(Op::CharClass);
        re.flags = self.flags;
        let mut negated = false;
        if let Some(rest) = t.strip_prefix('^') {
            negated = true;
            t = rest;
            // Add \n here, so the negation does the right thing.
            if self.flags & flags::CLASS_NL == 0 {
                re.rune.extend([u32::from('\n'), u32::from('\n')]);
            }
        }
        let class = &mut re.rune;
        // ] and - are okay as the first char of a class.
        let mut first = true;
        while !t.starts_with(']') || first {
            // POSIX: - is only okay unescaped as the first or the last char. Perl: anywhere.
            if self.flags & flags::PERL_X == 0 && !first && t.starts_with('-') && t != "-" && !t.starts_with("-]") {
                let end = 1 + t[1..].chars().next().map_or(0, char::len_utf8);
                return err(ERR_INVALID_CHAR_RANGE, &t[..end]);
            }
            first = false;

            if t.len() > 2
                && let Some(rest) = self.parse_named_class(t, class)?
            {
                t = rest;
                continue;
            }
            if let Some(rest) = self.parse_unicode_class(t, class)? {
                t = rest;
                continue;
            }
            if let Some(rest) = self.parse_perl_class_escape(t, class) {
                t = rest;
                continue;
            }

            // A single char or a simple range.
            let rng = t;
            let (lo, rest) = parse_class_char(t, s)?;
            t = rest;
            let mut hi = lo;
            // [a-] means (a|-).
            if t.len() >= 2 && t.starts_with('-') && !t.starts_with("-]") {
                (hi, t) = parse_class_char(&t[1..], s)?;
                if hi < lo {
                    return err(ERR_INVALID_CHAR_RANGE, &rng[..rng.len() - t.len()]);
                }
            }
            if self.flags & flags::FOLD_CASE == 0 {
                append_range(class, lo, hi);
            } else {
                append_folded_range(class, lo, hi);
            }
        }
        t = &t[1..];
        clean_class(class);
        if negated {
            negate_class(class);
        }
        self.push(re)?;
        Ok(t)
    }
}
