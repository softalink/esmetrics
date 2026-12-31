//! `lexer` of `parser.go`.
use std::sync::Arc;

use esm_runtime::gofmt::{quote, unquote};

use crate::Result;
use crate::query::QueryOptions;

/// Nested queries, parentheses and math operands beyond this are rejected, since the parser recurses.
/// Go's limit is the size of the goroutine stack.
const MAX_DEPTH: usize = 2000;

/// Tokens which can't start a compound token unless there is a whitespace in front of them.
const DENIED_FIRST_COMPOUND_TOKENS: &[&str] = &["/", ".", "$"];
/// Tokens allowed inside unquoted compound tokens, such as times, host names, paths and addresses.
const GLUE_COMPOUND_TOKENS: &[&str] = &["+", "-", "/", ":", ".", "$"];
/// The glue tokens which are operators in math expressions.
const MATH_STOP_COMPOUND_TOKENS: &[&str] = &["+", "-", "/"];
const QUERY_PART_TRAILERS: &[&str] = &["|", ")", ";", ""];

#[derive(Clone)]
pub(crate) struct Lexer<'a> {
    /// The unparsed tail of `orig`.
    pub s: &'a str,
    orig: &'a str,
    /// The current token; empty at the end.
    pub token: String,
    /// The token before unquoting.
    pub raw_token: &'a str,
    pub prev_raw_token: &'a str,
    pub is_skipped_space: bool,
    /// In nanoseconds, for relative `_time` filters.
    pub current_timestamp: i64,
    /// The options of the enclosing queries.
    pub options: Vec<Arc<QueryOptions>>,
    depth: usize,
}

/// `unicode.IsLetter(c) || unicode.IsDigit(c) || c == '_'`.
fn is_token_rune(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric() || c == '_';
    }
    use esm_util::regexutil::syntax;
    use std::sync::LazyLock;
    static CLASS: LazyLock<Vec<u32>> =
        LazyLock::new(|| syntax::parse(r"[\p{L}\p{Nd}]", syntax::flags::PERL).map(|re| re.rune).unwrap_or_default());
    let r = u32::from(c);
    CLASS
        .as_chunks::<2>()
        .0
        .binary_search_by(|&[lo, hi]| {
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

/// `unicode.IsSpace`.
fn is_space(c: char) -> bool {
    c.is_whitespace()
}

pub(crate) fn is_word(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_token_rune)
}

/// `strings.ToLower` for the comparison with keywords.
pub(crate) fn to_lower(s: &str) -> String {
    s.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect()
}

/// The end of the quoted string at the start of `s`, as `strconv.QuotedPrefix` finds it, and its value.
fn quoted_prefix(s: &str) -> Option<(usize, String)> {
    let mut chars = s.char_indices();
    let (_, q) = chars.next()?;
    if q == '`' {
        let end = s[1..].find('`')? + 1;
        // `strconv.Unquote` drops carriage returns of raw strings.
        return Some((end + 1, s[1..end].replace('\r', "")));
    }
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next()?;
            }
            '"' => return Some((i + 1, unquote(&s[..=i])?)),
            '\n' => return None,
            _ => {}
        }
    }
    None
}

/// `strconv.UnquoteChar(s, '\'')`: the character and the number of bytes it takes.
fn unquote_char(s: &str) -> Option<(char, usize)> {
    let mut it = s.chars();
    let c = it.next()?;
    if c == '\'' {
        return None;
    }
    if c != '\\' {
        return Some((c, c.len_utf8()));
    }
    let digits = |from: usize, n: usize, radix: u32| {
        let d = s.get(from..from + n)?;
        d.chars().try_fold(0u32, |v, c| Some(v * radix + c.to_digit(radix)?))
    };
    Some(match it.next()? {
        'a' => ('\x07', 2),
        'b' => ('\x08', 2),
        'f' => ('\x0c', 2),
        'n' => ('\n', 2),
        'r' => ('\r', 2),
        't' => ('\t', 2),
        'v' => ('\x0b', 2),
        c @ ('\\' | '\'') => (c, 2),
        'x' => (char::from_u32(digits(2, 2, 16)?)?, 4),
        'u' => (char::from_u32(digits(2, 4, 16)?)?, 6),
        'U' => (char::from_u32(digits(2, 8, 16)?)?, 10),
        '0'..='7' => (digits(1, 3, 8).filter(|v| *v < 256).and_then(char::from_u32)?, 4),
        _ => return None,
    })
}

/// The length of the single-quoted string at the start of `s`, and its value.
fn single_quoted_prefix(s: &str) -> Option<(usize, String)> {
    let mut size = 1;
    let mut value = String::new();
    while !s[size..].starts_with('\'') {
        let (c, n) = unquote_char(&s[size..])?;
        value.push(c);
        size += n;
    }
    Some((size + 1, value))
}

impl<'a> Lexer<'a> {
    pub fn new(s: &'a str, timestamp: i64) -> Self {
        let mut lex = Lexer {
            s,
            orig: s,
            token: String::new(),
            raw_token: "",
            prev_raw_token: "",
            is_skipped_space: false,
            current_timestamp: timestamp,
            options: Vec::new(),
            depth: 0,
        };
        lex.next_token();
        lex
    }

    /// Calls `f` one level deeper.
    pub fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.depth >= MAX_DEPTH {
            return Err(format!("the query is nested too deeply; the maximum depth is {MAX_DEPTH}"));
        }
        self.depth += 1;
        let result = f(self);
        self.depth = self.depth.saturating_sub(1);
        result
    }

    pub fn is_end(&self) -> bool {
        self.s.is_empty() && self.token.is_empty() && self.raw_token.is_empty()
    }

    pub fn is_quoted_token(&self) -> bool {
        self.token != self.raw_token
    }

    pub fn next_compound_token(&mut self) -> Result<String> {
        self.next_compound_token_ext(&[])
    }

    pub fn next_compound_math_token(&mut self) -> Result<String> {
        self.next_compound_token_ext(MATH_STOP_COMPOUND_TOKENS)
    }

    pub fn next_compound_token_ext(&mut self, stop_tokens: &[&str]) -> Result<String> {
        if self.is_quoted_token() {
            // Quoted tokens can't be a part of a compound token.
            return Ok(self.take_token());
        }
        if !self.is_skipped_space && self.is_keyword(DENIED_FIRST_COMPOUND_TOKENS) && is_word(self.prev_raw_token) {
            return Err(format!(
                "missing whitespace between {} and {}",
                quote(self.prev_raw_token),
                quote(&self.token)
            ));
        }
        if !self.is_allowed_compound_token(stop_tokens) {
            return Err(format!(
                "compound token cannot start with {}; put it into quotes if needed",
                quote(&self.token)
            ));
        }
        let mut s = self.take_token();
        while !self.is_skipped_space && self.is_allowed_compound_token(stop_tokens) {
            s.push_str(self.raw_token);
            self.next_token();
        }
        if GLUE_COMPOUND_TOKENS.contains(&s.as_str()) {
            return Err(format!("compound token cannot be equal to {}; put it into quotes if needed", quote(&s)));
        }
        Ok(s)
    }

    /// Returns the current token and moves to the next one.
    pub fn take_token(&mut self) -> String {
        let token = std::mem::take(&mut self.token);
        self.next_token();
        token
    }

    fn is_allowed_compound_token(&self, stop_tokens: &[&str]) -> bool {
        if self.is_quoted_token() || self.token.is_empty() || self.is_keyword(stop_tokens) {
            return false;
        }
        self.is_keyword(GLUE_COMPOUND_TOKENS) || is_word(&self.token)
    }

    pub fn check_prev_adjacent_token(&self, tokens: &[&str]) -> Result<()> {
        if self.is_skipped_space || self.prev_raw_token.is_empty() {
            return Ok(());
        }
        if !tokens.contains(&to_lower(self.prev_raw_token).as_str()) {
            return Err(format!(
                "missing whitespace or ':' between {} and {}; probably, the whole string must be put into quotes",
                quote(self.prev_raw_token),
                quote(&self.token)
            ));
        }
        Ok(())
    }

    pub fn is_query_part_trailer(&self) -> bool {
        self.is_keyword(QUERY_PART_TRAILERS)
    }

    /// Whether the current token is one of the lowercase `keywords`.
    pub fn is_keyword(&self, keywords: &[&str]) -> bool {
        !self.is_quoted_token() && keywords.contains(&to_lower(&self.token).as_str())
    }

    /// Skips the current token if it is one of `keywords`.
    pub fn skip(&mut self, keywords: &[&str]) -> bool {
        let found = self.is_keyword(keywords);
        if found {
            self.next_token();
        }
        found
    }

    /// Up to 50 bytes in front of the unparsed tail. A character cut in half is replaced.
    pub fn context(&self) -> std::borrow::Cow<'a, str> {
        let parsed = &self.orig.as_bytes()[..self.orig.len() - self.s.len()];
        String::from_utf8_lossy(&parsed[parsed.len().saturating_sub(50)..])
    }

    fn set_token(&mut self, s: &'a str, size: usize) {
        self.raw_token = &s[..size];
        self.token = self.raw_token.to_owned();
        self.s = &s[size..];
    }

    pub fn next_token(&mut self) {
        let mut s = self.s;
        self.prev_raw_token = self.raw_token;
        self.token = String::new();
        self.raw_token = "";
        self.is_skipped_space = false;
        loop {
            let trimmed = s.trim_start_matches(is_space);
            self.is_skipped_space |= trimmed.len() < s.len();
            s = trimmed;
            if !s.starts_with('#') {
                break;
            }
            // A comment ends with the line.
            s = s.find('\n').map_or("", |n| &s[n + 1..]);
        }
        let Some(c) = s.chars().next() else {
            self.s = "";
            return;
        };
        let word_len = s.find(|c| !is_token_rune(c)).unwrap_or(s.len());
        if word_len > 0 {
            return self.set_token(s, word_len);
        }
        let quoted = match c {
            '"' | '`' => quoted_prefix(s),
            '\'' => single_quoted_prefix(s),
            '=' if s[1..].starts_with('~') => return self.set_token(s, 2),
            '!' if s[1..].starts_with(['~', '=']) => return self.set_token(s, 2),
            _ => None,
        };
        match quoted {
            Some((size, token)) => {
                self.set_token(s, size);
                self.token = token;
            }
            None => self.set_token(s, c.len_utf8()),
        }
    }
}
