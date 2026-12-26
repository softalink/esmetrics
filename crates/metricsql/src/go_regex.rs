//! Go (RE2) regexp syntax on top of the `regex` crate.
use anyhow::{Result, anyhow};

/// A compiled regexp written in the Go syntax.
#[derive(Clone, Debug)]
pub struct Regexp {
    re: regex::Regex,
    expr: String,
}

impl Regexp {
    /// Compiles `expr` with the semantics of Go's `regexp.Compile`: `\d`, `\s`, `\w` and `\b` are ASCII,
    /// and `{` which doesn't start a valid repetition is a literal.
    pub fn new(expr: &str) -> Result<Self> {
        let translated = translate(expr)?;
        let re = regex::Regex::new(&translated).map_err(|err| anyhow!("error parsing regexp: {err}"))?;
        Ok(Self { re, expr: expr.to_owned() })
    }

    /// Returns the source expression.
    pub fn as_str(&self) -> &str {
        &self.expr
    }
}

/// Gives access to the matching methods of [`regex::Regex`].
impl std::ops::Deref for Regexp {
    type Target = regex::Regex;

    fn deref(&self) -> &regex::Regex {
        &self.re
    }
}

/// The maximum repetition count of RE2.
const MAX_REPEAT: u32 = 1000;

const DIGIT: &str = "0-9";
const SPACE: &str = r"\t\n\x0c\r ";
const WORD: &str = "0-9A-Za-z_";

struct Translator<'a> {
    expr: &'a str,
    rest: std::str::Chars<'a>,
    out: String,
    /// The end of the last repetition operator in `out`.
    repeated_end: usize,
}

fn translate(expr: &str) -> Result<String> {
    let mut t = Translator { expr, rest: expr.chars(), out: String::with_capacity(expr.len() + 8), repeated_end: 0 };
    t.run()?;
    Ok(t.out)
}

impl Translator<'_> {
    fn error(&self, code: &str, arg: &str) -> anyhow::Error {
        anyhow!("error parsing regexp: {code}: `{arg}`")
    }

    fn peek(&self) -> Option<char> {
        self.rest.clone().next()
    }

    fn eat(&mut self, c: char) -> bool {
        let found = self.peek() == Some(c);
        if found {
            self.rest.next();
        }
        found
    }

    fn run(&mut self) -> Result<()> {
        let mut open_groups = 0usize;
        // Whether the previous item was a repetition operator, which can't be repeated.
        let mut repeated = false;
        // The end of the last repeatable item in `out`. Go lets an operator skip over `(?flags)`,
        // so it may precede the end of `out`.
        let mut atom_end = 0;
        while let Some(c) = self.rest.next() {
            let mut is_repeat = false;
            let mut is_flags = false;
            match c {
                '\\' => self.escape()?,
                '[' => self.class()?,
                '(' => {
                    let start = self.out.len();
                    if self.group()? {
                        open_groups += 1;
                    } else {
                        is_flags = true;
                        // `regex` rejects the empty `(?)`.
                        if self.out[start..] == *"(?)" {
                            self.out.truncate(start);
                        }
                    }
                }
                ')' => {
                    open_groups = open_groups.checked_sub(1).ok_or_else(|| self.error("unexpected )", self.expr))?;
                    self.out.push(')');
                }
                '*' | '+' | '?' => {
                    self.check_nested(repeated, c)?;
                    self.push_repetition(atom_end, c.to_string())?;
                    is_repeat = true;
                }
                '{' => match self.repetition()? {
                    Some(rep) => {
                        self.check_nested(repeated, c)?;
                        self.push_repetition(atom_end, rep)?;
                        is_repeat = true;
                    }
                    None => self.out.push_str("\\{"),
                },
                c => self.out.push(c),
            }
            // A repetition may have been inserted before flags, which don't move the end of the item.
            if is_repeat {
                atom_end = self.repeated_end;
            } else if !is_flags {
                atom_end = self.out.len();
            }
            repeated = is_repeat;
        }
        if open_groups > 0 {
            return Err(self.error("missing closing )", self.expr));
        }
        Ok(())
    }

    fn check_nested(&self, repeated: bool, op: char) -> Result<()> {
        if repeated {
            return Err(self.error("invalid nested repetition operator", &op.to_string()));
        }
        Ok(())
    }

    /// Writes the repetition operator, with its optional lazy marker, after the item it applies to.
    fn push_repetition(&mut self, atom_end: usize, mut op: String) -> Result<()> {
        if atom_end == 0 {
            return Err(self.error("missing argument to repetition operator", &op));
        }
        if self.eat('?') {
            op.push('?');
        }
        self.out.insert_str(atom_end, &op);
        self.repeated_end = atom_end + op.len();
        Ok(())
    }

    /// Scans `{n}`, `{n,}` or `{n,m}` following `{`. Returns `None` if the brace is a literal.
    fn repetition(&mut self) -> Result<Option<String>> {
        let rest = self.rest.as_str();
        let Some(end) = rest.find('}') else {
            return Ok(None);
        };
        let body = &rest[..end];
        let (min, max) = match body.split_once(',') {
            Some((min, max)) => (min, Some(max)),
            None => (body, None),
        };
        let is_number =
            |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s.len() == 1 || !s.starts_with('0'));
        if !is_number(min) || max.is_some_and(|max| !max.is_empty() && !is_number(max)) {
            return Ok(None);
        }
        let count = |s: &str| s.parse::<u32>().ok().filter(|&n| n <= MAX_REPEAT);
        let lo = count(min);
        let hi = match max {
            None => lo,
            Some("") => Some(MAX_REPEAT),
            Some(max) => count(max),
        };
        let repetition = format!("{{{body}}}");
        if lo.is_none() || hi.is_none() || lo > hi && max != Some("") {
            return Err(self.error("invalid repeat count", &repetition));
        }
        self.rest = rest[end + 1..].chars();
        Ok(Some(repetition))
    }

    /// Checks the syntax following `(`, since `regex` supports more flags than Go.
    ///
    /// Returns false if the group doesn't stay open, as in `(?i)`.
    fn group(&mut self) -> Result<bool> {
        self.out.push('(');
        if !self.eat('?') {
            return Ok(true);
        }
        self.out.push('?');
        if matches!(self.peek(), Some('P' | '<')) {
            return Ok(true);
        }
        for c in self.rest.by_ref() {
            if !matches!(c, 'i' | 'm' | 's' | 'U' | '-' | ':' | ')') {
                break;
            }
            self.out.push(c);
            // `(?flags)` is complete, while `(?flags:` opens a group.
            if matches!(c, ':' | ')') {
                return Ok(c == ':');
            }
        }
        Err(self.error("invalid or unsupported Perl syntax", self.expr))
    }

    fn escape(&mut self) -> Result<()> {
        let Some(c) = self.rest.next() else {
            return Err(self.error("trailing backslash at end of expression", ""));
        };
        match c {
            'd' => self.push_class(DIGIT, false),
            'D' => self.push_class(DIGIT, true),
            's' => self.push_class(SPACE, false),
            'S' => self.push_class(SPACE, true),
            'w' => self.push_class(WORD, false),
            'W' => self.push_class(WORD, true),
            'b' => self.out.push_str(r"(?-u:\b)"),
            'B' => self.out.push_str(r"(?-u:\B)"),
            'A' | 'z' => {
                self.out.push('\\');
                self.out.push(c);
            }
            // Quoted literal text up to \E.
            'Q' => {
                let rest = self.rest.as_str();
                let (literal, tail) = rest.split_once("\\E").unwrap_or((rest, ""));
                for c in literal.chars() {
                    self.push_literal(u32::from(c));
                }
                self.rest = tail.chars();
            }
            'p' | 'P' => self.unicode_class(c)?,
            c => {
                let r = self.escaped_char(c)?;
                self.push_literal(r);
            }
        }
        Ok(())
    }

    fn push_class(&mut self, items: &str, negated: bool) {
        self.out.push_str(if negated { "[^" } else { "[" });
        self.out.push_str(items);
        self.out.push(']');
    }

    fn push_literal(&mut self, r: u32) {
        use std::fmt::Write;
        // Writing to a String cannot fail.
        let _ = write!(self.out, "\\x{{{r:x}}}");
    }

    fn unicode_class(&mut self, p: char) -> Result<()> {
        self.out.push('\\');
        self.out.push(p);
        match self.rest.next() {
            Some('{') => {
                self.out.push('{');
                for c in self.rest.by_ref() {
                    self.out.push(c);
                    if c == '}' {
                        return Ok(());
                    }
                }
                Err(self.error("invalid character class range", self.expr))
            }
            Some(c) => {
                self.out.push(c);
                Ok(())
            }
            None => Err(self.error("invalid character class range", self.expr)),
        }
    }

    /// Returns the code point of the escape sequence, which starts with `\c`.
    fn escaped_char(&mut self, c: char) -> Result<u32> {
        let invalid = |t: &Self| t.error("invalid escape sequence", &format!("\\{c}"));
        let octal = |t: &Self| t.peek().and_then(|c| c.to_digit(8));
        Ok(match c {
            'a' => 7,
            'f' => 12,
            'n' => 10,
            'r' => 13,
            't' => 9,
            'v' => 11,
            '0'..='7' => {
                // A single non-zero digit would be a backreference.
                if c != '0' && octal(self).is_none() {
                    return Err(invalid(self));
                }
                let mut r = u32::from(c) - u32::from('0');
                for _ in 0..2 {
                    let Some(d) = octal(self) else { break };
                    self.rest.next();
                    r = r * 8 + d;
                }
                r
            }
            'x' => {
                let mut r = 0;
                if self.eat('{') {
                    let mut digits = 0;
                    loop {
                        match self.rest.next() {
                            Some('}') if digits > 0 => break,
                            Some(h) => {
                                r = r * 16 + h.to_digit(16).ok_or_else(|| invalid(self))?;
                                digits += 1;
                            }
                            None => return Err(invalid(self)),
                        }
                        if r > 0x10ffff {
                            return Err(invalid(self));
                        }
                    }
                } else {
                    for _ in 0..2 {
                        let h = self.rest.next().and_then(|h| h.to_digit(16)).ok_or_else(|| invalid(self))?;
                        r = r * 16 + h;
                    }
                }
                r
            }
            c if c.is_ascii() && !c.is_ascii_alphanumeric() => u32::from(c),
            _ => return Err(invalid(self)),
        })
    }

    /// Translates a bracketed class. Every literal is written as `\x{..}`, so that none of the
    /// set operators of `regex` can be formed.
    fn class(&mut self) -> Result<()> {
        self.out.push('[');
        if self.eat('^') {
            self.out.push('^');
        }
        let mut first = true;
        loop {
            if !first && self.eat(']') {
                self.out.push(']');
                return Ok(());
            }
            first = false;
            if self.posix_class() {
                continue;
            }
            let Some(c) = self.rest.next() else {
                return Err(self.error("missing closing ]", self.expr));
            };
            let lo = if c == '\\' {
                match self.rest.next() {
                    Some(c @ ('d' | 'D' | 's' | 'S' | 'w' | 'W')) => {
                        let items = match c.to_ascii_lowercase() {
                            'd' => DIGIT,
                            's' => SPACE,
                            _ => WORD,
                        };
                        self.push_class(items, c.is_ascii_uppercase());
                        continue;
                    }
                    Some(c @ ('p' | 'P')) => {
                        self.unicode_class(c)?;
                        continue;
                    }
                    Some(c) => self.escaped_char(c)?,
                    None => return Err(self.error("trailing backslash at end of expression", "")),
                }
            } else {
                u32::from(c)
            };
            self.push_literal(lo);
            // `-` is literal if it is the last char of the class.
            let rest = self.rest.as_str();
            if !rest.starts_with('-') || rest.starts_with("-]") {
                continue;
            }
            self.rest.next();
            let hi = match self.rest.next() {
                Some('\\') => {
                    let c = self.rest.next().ok_or_else(|| self.error("missing closing ]", self.expr))?;
                    self.escaped_char(c)?
                }
                Some(c) => u32::from(c),
                None => return Err(self.error("missing closing ]", self.expr)),
            };
            if hi < lo {
                return Err(self.error("invalid character class range", self.expr));
            }
            self.out.push('-');
            self.push_literal(hi);
        }
    }

    /// Copies `[:name:]` if the input starts with it.
    fn posix_class(&mut self) -> bool {
        let rest = self.rest.as_str();
        let Some(end) = rest.strip_prefix("[:").and_then(|r| r.find(":]")) else {
            return false;
        };
        let len = end + 4;
        self.out.push_str(&rest[..len]);
        self.rest = rest[len..].chars();
        true
    }
}
