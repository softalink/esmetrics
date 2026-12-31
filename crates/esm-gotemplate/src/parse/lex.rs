//! `text/template/parse/lex.go`.
use esm_runtime::gofmt::quote;

const LEFT_DELIM: &str = "{{";
const RIGHT_DELIM: &str = "}}";
const TRIM_MARKER_LEN: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kind {
    Error,
    Eof,
    Assign,
    Declare,
    Bool,
    Char,
    CharConstant,
    Field,
    Identifier,
    LeftDelim,
    LeftParen,
    Number,
    Pipe,
    RawString,
    RightDelim,
    RightParen,
    Space,
    String,
    Text,
    Variable,
    Dot,
    // Keywords.
    Block,
    Break,
    Continue,
    Define,
    Else,
    End,
    If,
    Nil,
    Range,
    Template,
    With,
}

const KEYWORDS: [(&str, Kind); 11] = [
    ("block", Kind::Block),
    ("break", Kind::Break),
    ("continue", Kind::Continue),
    ("define", Kind::Define),
    ("else", Kind::Else),
    ("end", Kind::End),
    ("if", Kind::If),
    ("nil", Kind::Nil),
    ("range", Kind::Range),
    ("template", Kind::Template),
    ("with", Kind::With),
];

#[derive(Clone, Debug)]
pub(super) struct Item {
    pub kind: Kind,
    pub pos: usize,
    pub val: String,
    pub line: usize,
}

/// As errors show it.
impl std::fmt::Display for Item {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.kind {
            Kind::Eof => f.write_str("EOF"),
            Kind::Error => f.write_str(&self.val),
            Kind::Dot => f.write_str("<.>"),
            _ if KEYWORDS.iter().any(|(_, k)| *k == self.kind) => write!(f, "<{}>", self.val),
            _ if self.val.len() > 10 => {
                write!(f, "{}...", quote(&self.val.chars().take(10).collect::<String>()))
            }
            _ => f.write_str(&quote(&self.val)),
        }
    }
}

pub(super) struct Lexer<'a> {
    input: &'a str,
    pos: usize,
    start: usize,
    line: usize,
    start_line: usize,
    paren_depth: usize,
    inside_action: bool,
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

fn is_alphanumeric(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

fn has_left_trim_marker(s: &str) -> bool {
    s.strip_prefix('-').is_some_and(|s| s.starts_with(is_space))
}

fn has_right_trim_marker(s: &str) -> bool {
    s.strip_prefix(is_space).is_some_and(|s| s.starts_with('-'))
}

/// Go's `%#U`.
fn unicode_text(c: char) -> String {
    let shown = if c.is_control() { String::new() } else { format!(" '{c}'") };
    format!("U+{:04X}{shown}", u32::from(c))
}

impl<'a> Lexer<'a> {
    pub fn new(input: &'a str) -> Self {
        Lexer { input, pos: 0, start: 0, line: 1, start_line: 1, paren_depth: 0, inside_action: false }
    }

    fn rest(&self) -> &'a str {
        &self.input[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    /// The item from the start to the current position, which becomes the next start.
    fn emit(&mut self, kind: Kind) -> Item {
        let val = &self.input[self.start..self.pos];
        let item = Item { kind, pos: self.start, val: val.to_owned(), line: self.start_line };
        self.ignore();
        item
    }

    fn ignore(&mut self) {
        self.line += self.input[self.start..self.pos].matches('\n').count();
        self.start = self.pos;
        self.start_line = self.line;
    }

    /// An error ends the input.
    fn error(&mut self, val: impl Into<String>) -> Item {
        let item = Item { kind: Kind::Error, pos: self.start, val: val.into(), line: self.start_line };
        self.input = "";
        self.pos = 0;
        self.start = 0;
        self.inside_action = false;
        item
    }

    pub fn next_item(&mut self) -> Item {
        if self.inside_action { self.lex_inside_action() } else { self.lex_text() }
    }

    fn lex_text(&mut self) -> Item {
        loop {
            let Some(n) = self.rest().find(LEFT_DELIM) else {
                self.pos = self.input.len();
                return self.emit(if self.pos > self.start { Kind::Text } else { Kind::Eof });
            };
            if n > 0 {
                let end = self.pos + n;
                let mut text = &self.input[self.pos..end];
                if has_left_trim_marker(&self.input[end + LEFT_DELIM.len()..]) {
                    text = text.trim_end_matches(is_space);
                }
                self.pos += text.len();
                let item = self.emit(Kind::Text);
                self.pos = end;
                self.ignore();
                if !item.val.is_empty() {
                    return item;
                }
            }
            let after_delim = &self.rest()[LEFT_DELIM.len()..];
            let marker = if has_left_trim_marker(after_delim) { TRIM_MARKER_LEN } else { 0 };
            if !after_delim[marker..].starts_with("/*") {
                self.pos += LEFT_DELIM.len();
                let item = self.emit(Kind::LeftDelim);
                self.inside_action = true;
                self.pos += marker;
                self.ignore();
                self.paren_depth = 0;
                return item;
            }
            self.pos += LEFT_DELIM.len() + marker;
            self.ignore();
            if let Err(e) = self.skip_comment() {
                return self.error(e);
            }
        }
    }

    /// Whether there is a right delimiter, and whether it has a trim marker.
    fn at_right_delim(&self) -> (bool, bool) {
        let rest = self.rest();
        if has_right_trim_marker(rest) && rest[TRIM_MARKER_LEN..].starts_with(RIGHT_DELIM) {
            return (true, true);
        }
        (rest.starts_with(RIGHT_DELIM), false)
    }

    fn skip_comment(&mut self) -> Result<(), &'static str> {
        self.pos += 2;
        self.pos += self.rest().find("*/").ok_or("unclosed comment")? + 2;
        let (is_delim, trim) = self.at_right_delim();
        if !is_delim {
            return Err("comment ends before closing delimiter");
        }
        self.pos += RIGHT_DELIM.len() + if trim { TRIM_MARKER_LEN } else { 0 };
        if trim {
            self.skip_spaces();
        }
        self.ignore();
        Ok(())
    }

    fn skip_spaces(&mut self) {
        self.pos = self.input.len() - self.rest().trim_start_matches(is_space).len();
    }

    fn lex_right_delim(&mut self, trim: bool) -> Item {
        if trim {
            self.pos += TRIM_MARKER_LEN;
            self.ignore();
        }
        self.pos += RIGHT_DELIM.len();
        let item = self.emit(Kind::RightDelim);
        if trim {
            self.skip_spaces();
            self.ignore();
        }
        self.inside_action = false;
        item
    }

    fn lex_inside_action(&mut self) -> Item {
        let (is_delim, trim) = self.at_right_delim();
        if is_delim {
            return if self.paren_depth == 0 { self.lex_right_delim(trim) } else { self.error("unclosed left paren") };
        }
        let Some(c) = self.next() else { return self.error("unclosed action") };
        match c {
            _ if is_space(c) => self.lex_space(),
            '=' => self.emit(Kind::Assign),
            ':' if self.next() == Some('=') => self.emit(Kind::Declare),
            ':' => self.error("expected :="),
            '|' => self.emit(Kind::Pipe),
            '"' => self.lex_quoted('"', Kind::String, "unterminated quoted string"),
            '\'' => self.lex_quoted('\'', Kind::CharConstant, "unterminated character constant"),
            '`' => match self.rest().find('`') {
                Some(n) => {
                    self.pos += n + 1;
                    self.emit(Kind::RawString)
                }
                None => self.error("unterminated raw quoted string"),
            },
            '$' => self.lex_field_or_variable(Kind::Variable, Kind::Variable),
            '.' if self.peek().is_some_and(|c| !c.is_ascii_digit()) => {
                self.lex_field_or_variable(Kind::Field, Kind::Dot)
            }
            '.' | '+' | '-' | '0'..='9' => {
                self.pos -= 1;
                self.lex_number()
            }
            '(' => {
                self.paren_depth += 1;
                self.emit(Kind::LeftParen)
            }
            ')' if self.paren_depth == 0 => self.error("unexpected right paren"),
            ')' => {
                self.paren_depth -= 1;
                self.emit(Kind::RightParen)
            }
            _ if is_alphanumeric(c) => self.lex_identifier(),
            ' '..='~' => self.emit(Kind::Char),
            _ => self.error(format!("unrecognized character in action: {}", unicode_text(c))),
        }
    }

    /// The first space has been read. A trim marker needs its own space.
    fn lex_space(&mut self) -> Item {
        self.skip_spaces();
        let last = self.pos - 1;
        let tail = &self.input[last..];
        if has_right_trim_marker(tail) && tail[TRIM_MARKER_LEN..].starts_with(RIGHT_DELIM) {
            self.pos = last;
            if self.pos == self.start {
                return self.lex_right_delim(true);
            }
        }
        self.emit(Kind::Space)
    }

    /// Whether a field, a variable or an identifier may end here.
    fn at_terminator(&self) -> bool {
        self.peek().is_none_or(|c| is_space(c) || matches!(c, '.' | ',' | '|' | ':' | ')' | '('))
            || self.rest().starts_with(RIGHT_DELIM)
    }

    fn accept_word(&mut self) -> Result<(), Item> {
        self.pos = self.input.len() - self.rest().trim_start_matches(is_alphanumeric).len();
        match self.peek() {
            Some(c) if !self.at_terminator() => Err(self.error(format!("bad character {}", unicode_text(c)))),
            _ => Ok(()),
        }
    }

    fn lex_identifier(&mut self) -> Item {
        if let Err(e) = self.accept_word() {
            return e;
        }
        let word = &self.input[self.start..self.pos];
        let kind = match KEYWORDS.iter().find(|(name, _)| *name == word) {
            Some((_, kind)) => *kind,
            None if word == "true" || word == "false" => Kind::Bool,
            None => Kind::Identifier,
        };
        self.emit(kind)
    }

    /// `alone` is the kind if no name follows.
    fn lex_field_or_variable(&mut self, kind: Kind, alone: Kind) -> Item {
        if self.at_terminator() {
            return self.emit(alone);
        }
        match self.accept_word() {
            Ok(()) => self.emit(kind),
            Err(e) => e,
        }
    }

    fn lex_quoted(&mut self, quote: char, kind: Kind, error: &str) -> Item {
        loop {
            match self.next() {
                Some('\\') => {
                    if self.next().is_none_or(|c| c == '\n') {
                        return self.error(error);
                    }
                }
                None | Some('\n') => return self.error(error),
                Some(c) if c == quote => return self.emit(kind),
                Some(_) => {}
            }
        }
    }

    fn accept(&mut self, valid: &str) -> bool {
        let found = self.peek().is_some_and(|c| valid.contains(c));
        if found {
            self.pos += 1;
        }
        found
    }

    fn accept_run(&mut self, valid: &str) {
        while self.accept(valid) {}
    }

    fn scan_number(&mut self) -> bool {
        self.accept("+-");
        let mut digits = "0123456789_";
        if self.accept("0") {
            if self.accept("xX") {
                digits = "0123456789abcdefABCDEF_";
            } else if self.accept("oO") {
                digits = "01234567_";
            } else if self.accept("bB") {
                digits = "01_";
            }
        }
        self.accept_run(digits);
        if self.accept(".") {
            self.accept_run(digits);
        }
        if (digits.len() == 11 && self.accept("eE")) || (digits.len() == 23 && self.accept("pP")) {
            self.accept("+-");
            self.accept_run("0123456789_");
        }
        // Imaginary numbers aren't supported.
        let is_imaginary = self.accept("i");
        if self.peek().is_some_and(is_alphanumeric) {
            self.next();
            return false;
        }
        !is_imaginary
    }

    fn lex_number(&mut self) -> Item {
        // Two numbers in a row could only be a complex one.
        let mut is_valid = self.scan_number();
        if is_valid && matches!(self.peek(), Some('+' | '-')) {
            self.scan_number();
            is_valid = false;
        }
        if !is_valid {
            let text = quote(&self.input[self.start..self.pos]);
            return self.error(format!("bad number syntax: {text}"));
        }
        self.emit(Kind::Number)
    }
}
