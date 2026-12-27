//! The parser: a stack machine, as in Go.
use super::class::*;
use super::unicode::{MAX_RUNE, min_fold_rune, simple_fold};
use super::*;

mod chars;

/// The maximum height of a parse tree.
pub(super) const MAX_HEIGHT: u32 = 1000;
/// The maximum size of a compiled regexp in instructions.
const MAX_SIZE: i64 = (128 << 20) / (5 * 8);
/// The maximum number of runes in all the nodes of a tree.
const MAX_RUNES: usize = (128 << 20) / 4;

pub(super) struct Parser<'a> {
    flags: u16,
    stack: Vec<Regexp>,
    num_cap: u32,
    pub(super) whole_regexp: &'a str,
    num_runes: usize,
    /// The number of nested calls of `factor`.
    pub(super) factor_depth: u32,
}

/// Single char literal, class, `.` and `(?s:.)`.
pub(super) fn is_char_class(re: &Regexp) -> bool {
    (re.op == Op::Literal && re.rune.len() == 1) || matches!(re.op, Op::CharClass | Op::AnyCharNotNL | Op::AnyChar)
}

fn match_rune(re: &Regexp, r: u32) -> bool {
    match re.op {
        Op::Literal => re.rune == [r],
        Op::CharClass => re.rune.as_chunks::<2>().0.iter().any(|p| p[0] <= r && r <= p[1]),
        Op::AnyCharNotNL => r != u32::from('\n'),
        Op::AnyChar => true,
        _ => false,
    }
}

fn append_literal(r: &mut Vec<u32>, x: u32, fl: u16) {
    if fl & flags::FOLD_CASE != 0 {
        append_folded_range(r, x, x);
    } else {
        append_range(r, x, x);
    }
}

/// Makes `dst = dst|src`. `dst.op >= src.op` must hold.
pub(super) fn merge_char_class(dst: &mut Regexp, src: &Regexp) {
    match dst.op {
        Op::AnyCharNotNL => {
            if match_rune(src, u32::from('\n')) {
                dst.op = Op::AnyChar;
            }
        }
        Op::CharClass => {
            if src.op == Op::Literal {
                append_literal(&mut dst.rune, src.rune[0], src.flags);
            } else {
                append_class(&mut dst.rune, &src.rune);
            }
        }
        Op::Literal if src.rune[0] != dst.rune[0] || src.flags != dst.flags => {
            let first = dst.rune[0];
            dst.op = Op::CharClass;
            dst.rune.clear();
            append_literal(&mut dst.rune, first, dst.flags);
            append_literal(&mut dst.rune, src.rune[0], src.flags);
        }
        _ => {}
    }
}

/// Cleans `re` before adding it to an alternation.
pub(super) fn clean_alt(re: &mut Regexp) {
    if re.op != Op::CharClass {
        return;
    }
    clean_class(&mut re.rune);
    let nl = u32::from('\n');
    if re.rune == [0, MAX_RUNE] {
        re.rune = Vec::new();
        re.op = Op::AnyChar;
    } else if re.rune == [0, nl - 1, nl + 1, MAX_RUNE] {
        re.rune = Vec::new();
        re.op = Op::AnyCharNotNL;
    }
}

fn calc_height(re: &mut Regexp, force: bool) -> u32 {
    if force || re.height == 0 {
        let sub = re.sub.iter_mut().map(|s| calc_height(s, false)).max().unwrap_or(0);
        re.height = 1 + sub;
    }
    re.height
}

fn calc_size(re: &mut Regexp, force: bool) -> i64 {
    if !force && re.size != 0 {
        return re.size;
    }
    let count = re.sub.len() as i64;
    let mut subs = re.sub.iter_mut().map(|s| calc_size(s, false));
    let size = match re.op {
        Op::Literal => re.rune.len() as i64,
        // Star can be 1+ or 2+; assume 2 pessimistically.
        Op::Capture | Op::Star => subs.next().unwrap_or(0).saturating_add(2),
        Op::Plus | Op::Quest => subs.next().unwrap_or(0).saturating_add(1),
        Op::Concat => subs.fold(0, i64::saturating_add),
        Op::Alternate => subs.fold((count - 1).max(0), i64::saturating_add),
        Op::Repeat => {
            let sub = subs.next().unwrap_or(0);
            let (min, max) = (i64::from(re.min), i64::from(re.max));
            match re.max {
                -1 if re.min == 0 => sub.saturating_add(2),
                -1 => min.saturating_mul(sub).saturating_add(1),
                // x{2,5} = xx(x(x(x)?)?)?
                _ => max.saturating_mul(sub).saturating_add(max - min),
            }
        }
        _ => 0,
    };
    re.size = size.max(1);
    re.size
}

/// Reports whether the nested repetitions don't exceed `n` copies of the innermost thing.
fn repeat_is_valid(re: &Regexp, mut n: i32) -> bool {
    if re.op == Op::Repeat {
        let mut m = re.max;
        if m == 0 {
            return true;
        }
        if m < 0 {
            m = re.min;
        }
        if m > n {
            return false;
        }
        if m > 0 {
            n /= m;
        }
    }
    re.sub.iter().all(|sub| repeat_is_valid(sub, n))
}

impl Parser<'_> {
    pub(super) fn check_limits(&mut self, re: &mut Regexp) -> Result<(), Error> {
        if self.num_runes > MAX_RUNES || calc_size(re, true) > MAX_SIZE {
            return err(ERR_LARGE, self.whole_regexp);
        }
        if calc_height(re, true) > MAX_HEIGHT {
            return err(ERR_NESTING_DEPTH, self.whole_regexp);
        }
        Ok(())
    }

    /// Pushes `re` onto the parse stack.
    fn push(&mut self, mut re: Regexp) -> Result<(), Error> {
        self.num_runes += re.rune.len();
        let class = re.op == Op::CharClass;
        let r = &re.rune;
        // The case folding of a class which is turned into a literal.
        let single = if class && r.len() == 2 && r[0] == r[1] {
            Some(self.flags & !flags::FOLD_CASE)
        } else if class
            && ((r.len() == 4
                && r[0] == r[1]
                && r[2] == r[3]
                && simple_fold(r[0]) == r[2]
                && simple_fold(r[2]) == r[0])
                || (r.len() == 2 && r[0] + 1 == r[1] && simple_fold(r[0]) == r[1] && simple_fold(r[1]) == r[0]))
        {
            // A case-insensitive rune like [Aa] or [Δδ].
            Some(self.flags | flags::FOLD_CASE)
        } else {
            None
        };
        if let Some(fl) = single {
            if self.maybe_concat(Some(re.rune[0]), fl) {
                return Ok(());
            }
            re.op = Op::Literal;
            re.rune.truncate(1);
            re.flags = fl;
        } else {
            self.maybe_concat(None, 0);
        }
        self.check_limits(&mut re)?;
        self.stack.push(re);
        Ok(())
    }

    /// Concatenates the two literals on top of the stack. It is called before every push, so the
    /// topmost literal is no longer subject to operators like `*`.
    ///
    /// If `r` is given and there is a node left over, it is used to push `r`; returns true then.
    fn maybe_concat(&mut self, r: Option<u32>, fl: u16) -> bool {
        let n = self.stack.len();
        if n < 2 {
            return false;
        }
        let (head, tail) = self.stack.split_at_mut(n - 1);
        let (re1, re2) = (&mut tail[0], &mut head[n - 2]);
        if re1.op != Op::Literal
            || re2.op != Op::Literal
            || re1.flags & flags::FOLD_CASE != re2.flags & flags::FOLD_CASE
        {
            return false;
        }
        re2.rune.append(&mut re1.rune);
        // Cached limits of the grown literal are stale.
        re2.size = 0;
        if let Some(r) = r {
            re1.rune.push(r);
            re1.flags = fl;
            re1.size = 0;
            return true;
        }
        self.stack.pop();
        false
    }

    fn literal(&mut self, mut r: u32) -> Result<(), Error> {
        let mut re = Regexp::new(Op::Literal);
        re.flags = self.flags;
        if self.flags & flags::FOLD_CASE != 0 {
            r = min_fold_rune(r);
        }
        re.rune.push(r);
        self.push(re)
    }

    fn op(&mut self, op: Op) -> Result<(), Error> {
        self.op_with_flags(op, self.flags)
    }

    fn op_with_flags(&mut self, op: Op, fl: u16) -> Result<(), Error> {
        let mut re = Regexp::new(op);
        re.flags = fl;
        self.push(re)
    }

    /// Replaces the top of the stack with itself repeated. `before` is the pattern suffix starting
    /// at the repetition operator and `after` the one following it.
    fn repeat<'s>(
        &mut self,
        (op, min, max): (Op, i32, i32),
        before: &'s str,
        mut after: &'s str,
        last_repeat: Option<&'s str>,
    ) -> Result<&'s str, Error> {
        let mut fl = self.flags;
        if self.flags & flags::PERL_X != 0 {
            if let Some(rest) = after.strip_prefix('?') {
                after = rest;
                fl ^= flags::NON_GREEDY;
            }
            if let Some(last) = last_repeat {
                // Stacked repetition operators are not allowed: a** is a syntax error.
                return err(ERR_INVALID_REPEAT_OP, &last[..last.len() - after.len()]);
            }
        }
        let text = &before[..before.len() - after.len()];
        let Some(sub) = self.stack.pop_if(|s| s.op < Op::LeftParen) else {
            return err(ERR_MISSING_REPEAT_ARGUMENT, text);
        };
        let mut re = Regexp::new(op);
        re.min = min;
        re.max = max;
        re.flags = fl;
        re.sub.push(sub);
        self.check_limits(&mut re)?;
        if op == Op::Repeat && (min >= 2 || max >= 2) && !repeat_is_valid(&re, 1000) {
            return err(ERR_INVALID_REPEAT_SIZE, text);
        }
        self.stack.push(re);
        Ok(after)
    }

    /// Takes the nodes above the topmost `|` or `(`.
    fn take_above_pseudo(&mut self) -> Vec<Regexp> {
        let i = self.stack.iter().rposition(|re| re.op >= Op::LeftParen).map_or(0, |i| i + 1);
        self.stack.split_off(i)
    }

    /// Replaces the top of the stack with its concatenation.
    fn concat(&mut self) -> Result<(), Error> {
        self.maybe_concat(None, 0);
        let subs = self.take_above_pseudo();
        if subs.is_empty() {
            return self.push(Regexp::new(Op::EmptyMatch));
        }
        let re = self.collapse(subs, Op::Concat)?;
        self.push(re)
    }

    /// Replaces the top of the stack (above the topmost `(`) with its alternation.
    fn alternate(&mut self) -> Result<(), Error> {
        let mut subs = self.take_above_pseudo();
        // The others are already clean, see swap_vertical_bar.
        let Some(last) = subs.last_mut() else {
            return self.push(Regexp::new(Op::NoMatch));
        };
        clean_alt(last);
        let re = self.collapse(subs, Op::Alternate)?;
        self.push(re)
    }

    fn parse_vertical_bar(&mut self) -> Result<(), Error> {
        self.concat()?;
        // Things below a vertical bar become an alternation.
        if !self.swap_vertical_bar() {
            self.op(Op::VerticalBar)?;
        }
        Ok(())
    }

    /// If the top of the stack is an element followed by a vertical bar, swaps them.
    fn swap_vertical_bar(&mut self) -> bool {
        let n = self.stack.len();
        // Merge chars around the bar into a single class.
        if n >= 3
            && self.stack[n - 2].op == Op::VerticalBar
            && is_char_class(&self.stack[n - 1])
            && is_char_class(&self.stack[n - 3])
        {
            let Some(mut re1) = self.stack.pop() else {
                return false;
            };
            // Make the lower one the more complex of the two.
            if re1.op > self.stack[n - 3].op {
                std::mem::swap(&mut re1, &mut self.stack[n - 3]);
            }
            merge_char_class(&mut self.stack[n - 3], &re1);
            self.stack[n - 3].size = 0;
            return true;
        }
        if n >= 2 && self.stack[n - 2].op == Op::VerticalBar {
            if n >= 3 {
                // Now out of reach: clean opportunistically.
                clean_alt(&mut self.stack[n - 3]);
            }
            self.stack.swap(n - 2, n - 1);
            return true;
        }
        false
    }

    fn finish_group(&mut self) -> Result<(), Error> {
        self.concat()?;
        if self.swap_vertical_bar() {
            self.stack.pop();
        }
        self.alternate()
    }

    fn parse_right_paren(&mut self) -> Result<(), Error> {
        self.finish_group()?;
        let (Some(re1), Some(mut re2)) = (self.stack.pop(), self.stack.pop()) else {
            return err(ERR_UNEXPECTED_PAREN, self.whole_regexp);
        };
        if re2.op != Op::LeftParen {
            return err(ERR_UNEXPECTED_PAREN, self.whole_regexp);
        }
        // Restore the flags at the time of the paren.
        self.flags = re2.flags;
        if re2.cap == 0 {
            return self.push(re1);
        }
        re2.op = Op::Capture;
        re2.sub = vec![re1];
        self.push(re2)
    }

    /// Handles the constructs starting with `\` outside of classes.
    fn parse_backslash<'s>(&mut self, t: &'s str) -> Result<&'s str, Error> {
        if self.flags & flags::PERL_X != 0
            && let Some(&c) = t.as_bytes().get(1)
        {
            let op = match c {
                b'A' => Some(Op::BeginText),
                b'b' => Some(Op::WordBoundary),
                b'B' => Some(Op::NoWordBoundary),
                b'z' => Some(Op::EndText),
                // Any byte: not supported.
                b'C' => return err(ERR_INVALID_ESCAPE, &t[..2]),
                b'Q' => {
                    let (lit, rest) = t[2..].split_once(r"\E").unwrap_or((&t[2..], ""));
                    for c in lit.chars() {
                        self.literal(u32::from(c))?;
                    }
                    return Ok(rest);
                }
                _ => None,
            };
            if let Some(op) = op {
                self.op(op)?;
                return Ok(&t[2..]);
            }
        }

        let mut re = Regexp::new(Op::CharClass);
        re.flags = self.flags;
        if let Some(rest) = self.parse_unicode_class(t, &mut re.rune)? {
            self.push(re)?;
            return Ok(rest);
        }
        if let Some(rest) = self.parse_perl_class_escape(t, &mut re.rune) {
            self.push(re)?;
            return Ok(rest);
        }
        let (c, rest) = chars::parse_escape(t)?;
        self.literal(c)?;
        Ok(rest)
    }

    fn run(&mut self) -> Result<(), Error> {
        let mut t = self.whole_regexp;
        // The pattern suffix at the previous token, if it was a repetition operator.
        let mut last_repeat = None;
        while let Some(c) = t.chars().next() {
            let mut repeat = None;
            match c {
                '(' => {
                    if self.flags & flags::PERL_X != 0 && t.as_bytes().get(1) == Some(&b'?') {
                        t = self.parse_perl_flags(t)?;
                    } else {
                        self.num_cap += 1;
                        let mut re = Regexp::new(Op::LeftParen);
                        re.flags = self.flags;
                        re.cap = self.num_cap;
                        self.push(re)?;
                        t = &t[1..];
                    }
                }
                '|' => {
                    self.parse_vertical_bar()?;
                    t = &t[1..];
                }
                ')' => {
                    self.parse_right_paren()?;
                    t = &t[1..];
                }
                '^' => {
                    self.op(if self.flags & flags::ONE_LINE != 0 { Op::BeginText } else { Op::BeginLine })?;
                    t = &t[1..];
                }
                '$' => {
                    if self.flags & flags::ONE_LINE != 0 {
                        self.op_with_flags(Op::EndText, self.flags | flags::WAS_DOLLAR)?;
                    } else {
                        self.op(Op::EndLine)?;
                    }
                    t = &t[1..];
                }
                '.' => {
                    self.op(if self.flags & flags::DOT_NL != 0 { Op::AnyChar } else { Op::AnyCharNotNL })?;
                    t = &t[1..];
                }
                '[' => t = self.parse_class(t)?,
                '*' | '+' | '?' => {
                    let op = match c {
                        '*' => Op::Star,
                        '+' => Op::Plus,
                        _ => Op::Quest,
                    };
                    repeat = Some(t);
                    t = self.repeat((op, 0, 0), t, &t[1..], last_repeat)?;
                }
                '{' => match chars::parse_repeat(t) {
                    // If the repeat cannot be parsed, `{` is a literal.
                    None => {
                        self.literal(u32::from('{'))?;
                        t = &t[1..];
                    }
                    Some((min, max, after)) => {
                        if !(0..=1000).contains(&min) || max > 1000 || (max >= 0 && min > max) {
                            return err(ERR_INVALID_REPEAT_SIZE, &t[..t.len() - after.len()]);
                        }
                        repeat = Some(t);
                        t = self.repeat((Op::Repeat, min, max), t, after, last_repeat)?;
                    }
                },
                '\\' => t = self.parse_backslash(t)?,
                _ => {
                    self.literal(u32::from(c))?;
                    t = &t[c.len_utf8()..];
                }
            }
            last_repeat = repeat;
        }
        self.finish_group()
    }
}

/// Parses `s` according to the [`flags`].
pub fn parse(s: &str, fl: u16) -> Result<Regexp, Error> {
    if fl & flags::LITERAL != 0 {
        let mut re = Regexp::new(Op::Literal);
        re.flags = fl;
        re.rune = s.chars().map(u32::from).collect();
        return Ok(re);
    }
    let mut p = Parser { flags: fl, stack: Vec::new(), num_cap: 0, whole_regexp: s, num_runes: 0, factor_depth: 0 };
    p.run()?;
    match (p.stack.pop(), p.stack.is_empty()) {
        (Some(re), true) => Ok(re),
        _ => err(ERR_MISSING_PAREN, s),
    }
}
