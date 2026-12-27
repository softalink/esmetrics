//! A port of Go's `regexp/syntax`: parser, printer and simplifier.
//!
//! The `regexutil` fast paths depend on the exact parse tree Go builds (common prefixes factored
//! out of alternations, single-char alternations merged into classes) and on its string form, which
//! `regex-syntax` doesn't reproduce. Unicode tables come from `regex-syntax`.
mod class;
mod factor;
mod parse;
mod print;
mod simplify;
mod unicode;
mod unicode_classes;

pub use parse::parse;
pub(super) use unicode::fold_range;
pub use unicode::unicode_class;
pub use unicode_classes::UNICODE_CLASSES;

/// Parser flags, as in Go.
pub mod flags {
    pub const FOLD_CASE: u16 = 1 << 0;
    pub const LITERAL: u16 = 1 << 1;
    pub const CLASS_NL: u16 = 1 << 2;
    pub const DOT_NL: u16 = 1 << 3;
    pub const ONE_LINE: u16 = 1 << 4;
    pub const NON_GREEDY: u16 = 1 << 5;
    pub const PERL_X: u16 = 1 << 6;
    pub const UNICODE_GROUPS: u16 = 1 << 7;
    pub const WAS_DOLLAR: u16 = 1 << 8;

    /// As close to Perl as possible.
    pub const PERL: u16 = CLASS_NL | ONE_LINE | PERL_X | UNICODE_GROUPS;
}

/// A regular expression operator. The order matters: tightest binding first, and character class
/// operators from the simplest to the most complex.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Op {
    NoMatch,
    EmptyMatch,
    Literal,
    CharClass,
    AnyCharNotNL,
    AnyChar,
    BeginLine,
    EndLine,
    BeginText,
    EndText,
    WordBoundary,
    NoWordBoundary,
    Capture,
    Star,
    Plus,
    Quest,
    Repeat,
    Concat,
    Alternate,
    // Pseudo operators of the parsing stack.
    LeftParen,
    VerticalBar,
}

/// A node of a regular expression syntax tree.
#[derive(Clone, Debug)]
pub struct Regexp {
    pub op: Op,
    pub flags: u16,
    pub sub: Vec<Regexp>,
    /// Matched runes for `Literal`, range pairs for `CharClass`.
    pub rune: Vec<u32>,
    pub min: i32,
    /// -1 means no limit.
    pub max: i32,
    /// Capture index; zero for non-capturing parens of the parsing stack.
    pub cap: u32,
    pub name: String,
    /// Cached for the parser limits; zero until computed.
    height: u32,
    size: i64,
}

impl Regexp {
    pub fn new(op: Op) -> Self {
        Self {
            op,
            flags: 0,
            sub: Vec::new(),
            rune: Vec::new(),
            min: 0,
            max: 0,
            cap: 0,
            name: String::new(),
            height: 0,
            size: 0,
        }
    }

    /// Reports whether `self` and `y` have an identical structure.
    pub fn equal(&self, y: &Self) -> bool {
        if self.op != y.op {
            return false;
        }
        let same_greed = self.flags & flags::NON_GREEDY == y.flags & flags::NON_GREEDY;
        let subs_equal = || self.sub.len() == y.sub.len() && self.sub.iter().zip(&y.sub).all(|(a, b)| a.equal(b));
        match self.op {
            Op::EndText => self.flags & flags::WAS_DOLLAR == y.flags & flags::WAS_DOLLAR,
            Op::Literal | Op::CharClass => {
                self.flags & flags::FOLD_CASE == y.flags & flags::FOLD_CASE && self.rune == y.rune
            }
            Op::Alternate | Op::Concat => subs_equal(),
            Op::Star | Op::Plus | Op::Quest => same_greed && subs_equal(),
            Op::Repeat => same_greed && self.min == y.min && self.max == y.max && subs_equal(),
            Op::Capture => self.cap == y.cap && self.name == y.name && subs_equal(),
            _ => true,
        }
    }
}

/// A parse error with Go's message format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub code: &'static str,
    pub expr: String,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "error parsing regexp: {}: `{}`", self.code, self.expr)
    }
}

impl std::error::Error for Error {}

pub(crate) const ERR_INVALID_CHAR_RANGE: &str = "invalid character class range";
pub(crate) const ERR_INVALID_ESCAPE: &str = "invalid escape sequence";
pub(crate) const ERR_INVALID_NAMED_CAPTURE: &str = "invalid named capture";
pub(crate) const ERR_INVALID_PERL_OP: &str = "invalid or unsupported Perl syntax";
pub(crate) const ERR_INVALID_REPEAT_OP: &str = "invalid nested repetition operator";
pub(crate) const ERR_INVALID_REPEAT_SIZE: &str = "invalid repeat count";
pub(crate) const ERR_MISSING_BRACKET: &str = "missing closing ]";
pub(crate) const ERR_MISSING_PAREN: &str = "missing closing )";
pub(crate) const ERR_MISSING_REPEAT_ARGUMENT: &str = "missing argument to repetition operator";
pub(crate) const ERR_TRAILING_BACKSLASH: &str = "trailing backslash at end of expression";
pub(crate) const ERR_UNEXPECTED_PAREN: &str = "unexpected )";
pub(crate) const ERR_NESTING_DEPTH: &str = "expression nests too deeply";
pub(crate) const ERR_LARGE: &str = "expression too large";

fn err<T>(code: &'static str, expr: &str) -> Result<T, Error> {
    Err(Error { code, expr: expr.to_owned() })
}

#[cfg(test)]
mod tests;
