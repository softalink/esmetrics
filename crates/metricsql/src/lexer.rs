//! Tokenizer (`lexer.go`).
use anyhow::{Result, anyhow};

use crate::duration::scan_duration;
use crate::gostr::{quote, to_lower};
use crate::ident::{is_ident_prefix, scan_ident};
use crate::number::{is_positive_number_prefix, scan_positive_number};
use crate::operators::scan_binary_op_prefix;

/// Splits a query into tokens and supports stepping back over them.
pub(crate) struct Lexer {
    /// The currently parsed token. An empty token means EOF.
    pub(crate) token: String,

    prev_tokens: Vec<String>,
    next_tokens: Vec<String>,

    buf: String,
    /// Offset of the not yet tokenized tail of `buf`.
    pos: usize,

    err: Option<String>,
}

impl Lexer {
    pub(crate) fn new(s: &str) -> Self {
        Self {
            token: String::new(),
            prev_tokens: Vec::new(),
            next_tokens: Vec::new(),
            buf: s.to_owned(),
            pos: 0,
            err: None,
        }
    }

    fn tail(&self) -> &str {
        &self.buf[self.pos..]
    }

    /// The current token followed by the unparsed data.
    pub(crate) fn context(&self) -> String {
        format!("{}{}", self.token, self.tail())
    }

    /// Makes `curr_token` current and returns `s_head` to the unparsed data.
    pub(crate) fn push_back(&mut self, curr_token: String, s_head: &str) {
        self.token = curr_token;
        self.buf.insert_str(self.pos, s_head);
    }

    pub(crate) fn next(&mut self) -> Result<()> {
        if let Some(err) = &self.err {
            return Err(anyhow!("{err}"));
        }
        let token = match self.next_tokens.pop() {
            Some(token) => Ok(token),
            None => self.scan_token(),
        };
        match token {
            Ok(token) => {
                self.prev_tokens.push(std::mem::replace(&mut self.token, token));
                Ok(())
            }
            Err(err) => {
                self.prev_tokens.push(self.token.clone());
                self.err = Some(err.to_string());
                Err(err)
            }
        }
    }

    /// Steps one token back.
    pub(crate) fn prev(&mut self) {
        let prev = self.prev_tokens.pop().unwrap_or_default();
        self.next_tokens.push(std::mem::replace(&mut self.token, prev));
    }

    fn scan_token(&mut self) -> Result<String> {
        loop {
            // Skip whitespace
            let skipped = self.tail().bytes().take_while(|&b| is_space_char(b)).count();
            self.pos += skipped;
            let s = &self.buf[self.pos..];
            let Some(first) = s.bytes().next() else {
                return Ok(String::new());
            };
            if first == b'#' {
                // Skip comment till the end of string
                let Some(n) = s.find('\n') else {
                    return Ok(String::new());
                };
                self.pos += n + 1;
                continue;
            }
            let n = match first {
                b'{' | b'}' | b'[' | b']' | b'(' | b')' | b',' | b'@' => 1,
                _ if is_ident_prefix(s) => scan_ident(s).len(),
                _ if is_string_prefix(s) => scan_string(s)?.len(),
                _ => {
                    if let Some(n) =
                        scan_binary_op_prefix(s).or_else(|| scan_tag_filter_op_prefix(s)).or_else(|| scan_duration(s))
                    {
                        n
                    } else if is_positive_number_prefix(s) {
                        scan_positive_number(s)?.len()
                    } else if s.starts_with("$__interval") {
                        "$__interval".len()
                    } else if s.starts_with("$__rate_interval") {
                        self.pos += "$__rate_interval".len();
                        return Ok("$__interval".to_owned());
                    } else {
                        return Err(anyhow!("cannot recognize {}", quote(s)));
                    }
                }
            };
            let token = s[..n].to_owned();
            self.pos += n;
            return Ok(token);
        }
    }
}

fn scan_string(s: &str) -> Result<&str> {
    let b = s.as_bytes();
    if b.len() < 2 {
        return Err(anyhow!("cannot find end of string in {}", quote(s)));
    }
    let quote_char = b[0];
    let mut i = 1;
    loop {
        let Some(n) = b[i..].iter().position(|&c| c == quote_char) else {
            return Err(anyhow!("cannot find closing quote {} for the string {}", quote_char as char, quote(s)));
        };
        i += n;
        let backslashes = b[..i].iter().rev().take_while(|&&c| c == b'\\').count();
        if backslashes % 2 == 0 {
            return Ok(&s[..=i]);
        }
        i += 1;
    }
}

pub(crate) fn is_eof(s: &str) -> bool {
    s.is_empty()
}

fn scan_tag_filter_op_prefix(s: &str) -> Option<usize> {
    match s.as_bytes() {
        [b'=', b'~', ..] | [b'!', b'~', ..] | [b'!', b'=', ..] => Some(2),
        [b'=', ..] => Some(1),
        _ => None,
    }
}

pub(crate) fn is_inf_or_nan(s: &str) -> bool {
    s.len() == 3 && matches!(&*to_lower(s), "inf" | "nan")
}

pub(crate) fn is_offset(s: &str) -> bool {
    to_lower(s) == "offset"
}

/// See <https://prometheus.io/docs/prometheus/latest/querying/basics/#string-literals>
pub(crate) fn is_string_prefix(s: &str) -> bool {
    matches!(s.bytes().next(), Some(b'"' | b'\'' | b'`'))
}

pub(crate) fn is_space_char(ch: u8) -> bool {
    matches!(ch, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}
