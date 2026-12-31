//! The printer behind the functions of this module, after `print.go` and `format.go`.
use esm_runtime::gofmt::quote;

use super::format_float;
use crate::time::Time;
use crate::value::Value;

/// Go ignores widths and precisions above this.
const MAX_NUMBER: i64 = 1_000_000;

#[derive(Clone, Default)]
struct Flags {
    width: Option<usize>,
    precision: Option<usize>,
    minus: bool,
    plus: bool,
    sharp: bool,
    space: bool,
    zero: bool,
    /// `%+v`.
    plus_v: bool,
    /// `%#v`.
    sharp_v: bool,
}

#[derive(Default)]
pub(super) struct Printer {
    pub out: String,
    flags: Flags,
    /// Inside of an error text, where methods aren't called.
    erroring: bool,
}

/// Reads a decimal number at `i`; returns it and the position behind it.
fn parse_number(f: &[u8], mut i: usize) -> (Option<usize>, usize) {
    let mut n: Option<i64> = None;
    while let Some(d) = f.get(i).filter(|c| c.is_ascii_digit()) {
        if n.unwrap_or(0) > MAX_NUMBER {
            return (None, f.len());
        }
        n = Some(n.unwrap_or(0) * 10 + i64::from(d - b'0'));
        i += 1;
    }
    (n.map(|n| n as usize), i)
}

/// The state of [`Printer::printf`]: where the next argument is.
struct Args<'a> {
    args: &'a [Value],
    next: usize,
    /// Whether the last item was an index such as `[3]`.
    after_index: bool,
    is_good: bool,
    reordered: bool,
}

impl Args<'_> {
    /// Reads an index such as `[3]` at `i`.
    fn index(&mut self, f: &[u8], i: usize) -> usize {
        self.after_index = false;
        if f.get(i) != Some(&b'[') {
            return i;
        }
        self.reordered = true;
        let Some(len) = f[i..].iter().position(|c| *c == b']') else {
            self.is_good = false;
            return i + 1;
        };
        let (n, end) = parse_number(f, i + 1);
        match n.filter(|n| end == i + len && (1..=self.args.len()).contains(n)) {
            Some(n) => {
                self.next = n - 1;
                self.after_index = true;
            }
            None => self.is_good = false,
        }
        i + len + 1
    }

    /// The integer for a `*`.
    fn star(&mut self) -> Option<i64> {
        let arg = self.args.get(self.next)?;
        self.next += 1;
        let n = arg.as_int().or_else(|| i64::try_from(arg.as_uint()?).ok());
        n.filter(|n| n.abs() <= MAX_NUMBER)
    }
}

impl Printer {
    pub fn printf(&mut self, format: &str, args: &[Value]) {
        let f = format.as_bytes();
        let mut a = Args { args, next: 0, after_index: false, is_good: true, reordered: false };
        let mut i = 0;
        while i < f.len() {
            let text = format[i..].find('%').map_or(f.len(), |n| i + n);
            self.out.push_str(&format[i..text]);
            i = text + 1;
            if text == f.len() {
                break;
            }
            i = self.directive(format, i, &mut a);
        }
        if !a.reordered && a.next < args.len() {
            self.flags = Flags::default();
            self.out.push_str("%!(EXTRA ");
            for (i, arg) in args[a.next..].iter().enumerate() {
                if i > 0 {
                    self.out.push_str(", ");
                }
                self.print_typed(arg);
            }
            self.out.push(')');
        }
    }

    /// Handles the directive whose `%` is in front of `i`; returns the position behind it.
    fn directive(&mut self, format: &str, mut i: usize, a: &mut Args) -> usize {
        let f = format.as_bytes();
        self.flags = Flags::default();
        a.is_good = true;
        a.after_index = false;
        while let Some(c) = f.get(i) {
            match c {
                b'#' => self.flags.sharp = true,
                b'0' => self.flags.zero = true,
                b'+' => self.flags.plus = true,
                b'-' => self.flags.minus = true,
                b' ' => self.flags.space = true,
                _ => break,
            }
            i += 1;
        }
        i = a.index(f, i);
        if f.get(i) == Some(&b'*') {
            i += 1;
            match a.star() {
                Some(n) => {
                    self.flags.width = Some(n.unsigned_abs() as usize);
                    self.flags.minus |= n < 0;
                    self.flags.zero &= n >= 0;
                }
                None => self.out.push_str("%!(BADWIDTH)"),
            }
            a.after_index = false;
        } else {
            (self.flags.width, i) = parse_number(f, i);
            a.is_good &= !(a.after_index && self.flags.width.is_some());
        }
        if f.get(i) == Some(&b'.') && i + 1 < f.len() {
            i = self.precision(f, i + 1, a);
        }
        if !a.after_index {
            i = a.index(f, i);
        }
        let Some(verb) = format.get(i..).and_then(|s| s.chars().next()) else {
            self.out.push_str("%!(NOVERB)");
            return f.len();
        };
        i += verb.len_utf8();
        if verb == '%' {
            self.out.push('%');
        } else if !a.is_good {
            self.out.push_str(&format!("%!{verb}(BADINDEX)"));
        } else if let Some(arg) = a.args.get(a.next) {
            a.next += 1;
            if verb == 'v' {
                self.flags.sharp_v = std::mem::take(&mut self.flags.sharp);
                self.flags.plus_v = std::mem::take(&mut self.flags.plus);
            }
            self.print(arg, verb);
        } else {
            self.out.push_str(&format!("%!{verb}(MISSING)"));
        }
        i
    }

    fn precision(&mut self, f: &[u8], mut i: usize, a: &mut Args) -> usize {
        a.is_good &= !a.after_index;
        i = a.index(f, i);
        if f.get(i) == Some(&b'*') {
            let n = a.star();
            self.flags.precision = n.and_then(|n| usize::try_from(n).ok());
            if self.flags.precision.is_none() {
                self.out.push_str("%!(BADPREC)");
            }
            a.after_index = false;
            return i + 1;
        }
        let (n, end) = parse_number(f, i);
        self.flags.precision = Some(n.unwrap_or(0));
        end
    }

    /// `type=value`.
    fn print_typed(&mut self, v: &Value) {
        if matches!(v, Value::Nil | Value::Invalid) {
            self.out.push_str("<nil>");
            return;
        }
        self.out.push_str(&v.type_name());
        self.out.push('=');
        self.print(v, 'v');
    }

    fn bad_verb(&mut self, v: &Value, verb: char) {
        let erroring = std::mem::replace(&mut self.erroring, true);
        self.out.push_str(&format!("%!{verb}("));
        self.print_typed(v);
        self.out.push(')');
        self.erroring = erroring;
    }

    pub fn print(&mut self, v: &Value, verb: char) {
        match verb {
            'T' => {
                let name = if matches!(v, Value::Nil) { "<nil>".to_owned() } else { v.type_name() };
                return self.print_str(v, &name, 's');
            }
            'p' => return self.bad_verb(v, verb),
            _ => {}
        }
        if !self.erroring
            && !self.flags.sharp_v
            && matches!(verb, 'v' | 's' | 'x' | 'X' | 'q')
            && let Some(s) = v.stringer()
        {
            return self.print_str(v, &s, verb);
        }
        if let Some(n) = v.as_int() {
            return self.print_int(v, n.unsigned_abs(), n < 0, verb);
        }
        if let Some(n) = v.as_uint() {
            if verb == 'v' && self.flags.sharp_v {
                self.flags.sharp = true;
                return self.print_int(v, n, false, 'x');
            }
            return self.print_int(v, n, false, verb);
        }
        match v {
            Value::Nil | Value::Invalid if verb == 'v' => self.pad("<nil>"),
            Value::Bool(b) if matches!(verb, 't' | 'v') => self.pad(if *b { "true" } else { "false" }),
            Value::Float(f) => self.print_float(v, *f, verb),
            Value::Str(s) | Value::Html(s) => self.print_str(v, s, verb),
            Value::StrMap(m) => self.print_map(v, m.iter().map(|(k, v)| (k, Value::from(v.as_str()))), verb),
            Value::AnyMap(m) => self.print_map(v, m.iter().map(|(k, v)| (k, v.clone())), verb),
            Value::List { items, .. } => self.print_list(v, items, verb),
            Value::Struct(s) => self.print_struct(v, &s.fields, verb),
            Value::Time(t) => self.print_time(*t, verb),
            // Go prints the unexported fields.
            Value::Location(l) => self.pad(l.name()),
            _ => self.bad_verb(v, verb),
        }
    }

    fn print_map(&mut self, v: &Value, items: impl Iterator<Item = (impl AsRef<str>, Value)>, verb: char) {
        let sharp = self.flags.sharp_v;
        self.out.push_str(&if sharp { v.type_name() + "{" } else { "map[".to_owned() });
        for (i, (key, value)) in items.enumerate() {
            if i > 0 {
                self.out.push_str(if sharp { ", " } else { " " });
            }
            self.print(&Value::from(key.as_ref()), verb);
            self.out.push(':');
            self.print_nested(&value, verb);
        }
        self.out.push(if sharp { '}' } else { ']' });
    }

    fn print_nested(&mut self, v: &Value, verb: char) {
        match v {
            Value::Nil if self.flags.sharp_v => self.out.push_str("interface {}(nil)"),
            Value::Nil => self.out.push_str("<nil>"),
            _ => self.print(v, verb),
        }
    }

    fn print_list(&mut self, v: &Value, items: &[Value], verb: char) {
        let sharp = self.flags.sharp_v;
        self.out.push_str(&if sharp { v.type_name() + "{" } else { "[".to_owned() });
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                self.out.push_str(if sharp { ", " } else { " " });
            }
            self.print_nested(item, verb);
        }
        self.out.push(if sharp { '}' } else { ']' });
    }

    fn print_struct(&mut self, v: &Value, fields: &[(&str, Value)], verb: char) {
        let sharp = self.flags.sharp_v;
        if sharp {
            self.out.push_str(&v.type_name());
        }
        self.out.push('{');
        for (i, (name, value)) in fields.iter().enumerate() {
            if i > 0 {
                self.out.push_str(if sharp { ", " } else { " " });
            }
            if sharp || self.flags.plus_v {
                self.out.push_str(name);
                self.out.push(':');
            }
            self.print_nested(value, verb);
        }
        self.out.push('}');
    }

    /// Prints the unexported fields of a time, whose location is always shown as the nil pointer of UTC.
    fn print_time(&mut self, t: Time, verb: char) {
        const YEAR_1_TO_1970: i64 = 62_135_596_800;
        self.out.push('{');
        self.print(&Value::Uint64(t.nanosecond().into()), verb);
        self.out.push(' ');
        self.print(&Value::Int64(t.unix_secs().wrapping_add(YEAR_1_TO_1970)), verb);
        self.out.push(' ');
        match verb {
            'v' => self.pad("<nil>"),
            'b' | 'o' | 'd' | 'x' | 'X' => self.print_int(&Value::Uint64(0), 0, false, verb),
            _ => self.out.push_str(&format!("%!{verb}(*time.Location=<nil>)")),
        }
        self.out.push('}');
    }

    /// Writes `s`, filled up to the width.
    fn pad(&mut self, s: &str) {
        self.pad_with(s, if self.flags.zero && !self.flags.minus { '0' } else { ' ' });
    }

    fn pad_with(&mut self, s: &str, fill: char) {
        let missing = self.flags.width.unwrap_or(0).saturating_sub(s.chars().count());
        let padding = std::iter::repeat_n(fill, missing);
        if self.flags.minus {
            self.out.push_str(s);
            self.out.extend(padding);
        } else {
            self.out.extend(padding);
            self.out.push_str(s);
        }
    }

    fn print_str(&mut self, v: &Value, s: &str, verb: char) {
        let cut = |s: &str, n: Option<usize>| -> String { s.chars().take(n.unwrap_or(usize::MAX)).collect() };
        match verb {
            'v' if self.flags.sharp_v => self.pad(&quote(s)),
            'v' | 's' => {
                let s = cut(s, self.flags.precision);
                self.pad(&s);
            }
            'x' | 'X' => {
                let s = self.hex(s.as_bytes(), verb == 'X');
                self.pad(&s);
            }
            'q' => {
                let s = cut(s, self.flags.precision);
                let can_backquote = !s.chars().any(|c| c == '`' || c == '\u{feff}' || (c.is_control() && c != '\t'));
                let quoted = if self.flags.sharp && can_backquote {
                    format!("`{s}`")
                } else if self.flags.plus {
                    quote_to_ascii(&s)
                } else {
                    quote(&s)
                };
                self.pad(&quoted);
            }
            _ => self.bad_verb(v, verb),
        }
    }

    fn hex(&self, b: &[u8], upper: bool) -> String {
        let b = &b[..b.len().min(self.flags.precision.unwrap_or(usize::MAX))];
        let prefix = match (self.flags.sharp, upper) {
            (false, _) => "",
            (true, false) => "0x",
            (true, true) => "0X",
        };
        let mut s = String::new();
        for (i, c) in b.iter().enumerate() {
            if self.flags.space && i > 0 {
                s.push(' ');
            }
            if i == 0 || self.flags.space {
                s.push_str(prefix);
            }
            s.push_str(&if upper { format!("{c:02X}") } else { format!("{c:02x}") });
        }
        s
    }

    fn print_int(&mut self, v: &Value, n: u64, negative: bool, verb: char) {
        let digits = match verb {
            'v' | 'd' => n.to_string(),
            'b' => format!("{n:b}"),
            'o' | 'O' => format!("{n:o}"),
            'x' => format!("{n:x}"),
            'X' => format!("{n:X}"),
            'c' | 'q' | 'U' => return self.print_char(n, negative, verb),
            _ => return self.bad_verb(v, verb),
        };
        let f = &self.flags;
        if f.precision == Some(0) && n == 0 {
            self.flags.zero = false;
            return self.pad_with("", ' ');
        }
        let sign = if negative {
            "-"
        } else if f.plus {
            "+"
        } else if f.space {
            " "
        } else {
            ""
        };
        let min_digits = match (f.precision, f.width) {
            (Some(p), _) => p,
            (None, Some(w)) if f.zero && !f.minus => w - sign.len().min(w),
            _ => 0,
        };
        let digits = format!("{digits:0>min_digits$}");
        let prefix = match verb {
            'O' => "0o",
            'b' if f.sharp => "0b",
            'o' if f.sharp && !digits.starts_with('0') => "0",
            'x' if f.sharp => "0x",
            'X' if f.sharp => "0X",
            _ => "",
        };
        self.pad_with(&format!("{sign}{prefix}{digits}"), ' ');
    }

    fn print_char(&mut self, n: u64, negative: bool, verb: char) {
        let c = u32::try_from(n).ok().filter(|_| !negative).and_then(char::from_u32);
        let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
        match verb {
            'c' => self.pad(&c.to_string()),
            'q' => {
                let quoted = quote(&c.to_string());
                let inner = match c {
                    '\'' => r"\'",
                    '"' => "\"",
                    _ => &quoted[1..quoted.len() - 1],
                };
                self.pad(&format!("'{inner}'"));
            }
            _ => {
                let n = if negative { n.wrapping_neg() } else { n };
                let min = self.flags.precision.unwrap_or(4).max(4);
                let shown = if self.flags.sharp { format!(" '{c}'") } else { String::new() };
                self.pad_with(&format!("U+{n:0>min$X}{shown}"), ' ');
            }
        }
    }

    fn print_float(&mut self, v: &Value, n: f64, verb: char) {
        let (base, default) = match verb {
            'v' | 'g' | 'G' => ('g', None),
            'f' | 'F' => ('f', Some(6)),
            'e' | 'E' => ('e', Some(6)),
            _ => return self.bad_verb(v, verb),
        };
        let precision = self.flags.precision.or(default);
        let mut s = format_float(n, base, precision);
        if verb == 'G' || verb == 'E' {
            s = s.replace('e', "E");
        }
        if !s.starts_with(['-', '+']) {
            s.insert(0, '+');
        }
        let f = self.flags.clone();
        if f.space && s.starts_with('+') && !f.plus {
            s.replace_range(..1, " ");
        }
        if !n.is_finite() {
            // Infinities keep their sign, and zeros don't fill them up.
            let s = if n.is_nan() && !f.space && !f.plus { &s[1..] } else { &s };
            return self.pad_with(s, ' ');
        }
        if f.sharp {
            s = with_decimal_point(&s, (base == 'g').then(|| precision.unwrap_or(6)));
        }
        if !f.plus && s.starts_with('+') {
            return self.pad(&s[1..]);
        }
        let width = f.width.unwrap_or(0);
        if f.zero && !f.minus && width > s.len() {
            let zeros = "0".repeat(width - s.len());
            self.out.push_str(&format!("{}{zeros}{}", &s[..1], &s[1..]));
            return;
        }
        self.pad(&s);
    }
}

/// The `#` flag for floats: there is always a decimal point, and `digits` significant digits are kept.
fn with_decimal_point(s: &str, digits: Option<usize>) -> String {
    let (number, tail) = s.find(['e', 'E']).map_or((s, ""), |i| s.split_at(i));
    let mut out = number.to_owned();
    let unsigned = &number[1..];
    let mut seen = unsigned.bytes().filter(u8::is_ascii_digit).skip_while(|c| *c == b'0').count();
    if !number.contains('.') {
        if unsigned == "0" {
            seen += 1;
        }
        out.push('.');
    }
    out.push_str(&"0".repeat(digits.unwrap_or(0).saturating_sub(seen)));
    out + tail
}

/// `strconv.QuoteToASCII`.
fn quote_to_ascii(s: &str) -> String {
    let escape = |c: char| match u32::from(c) {
        n if n < 0x80 => c.to_string(),
        n if n < 0x1_0000 => format!("\\u{n:04x}"),
        n => format!("\\U{n:08x}"),
    };
    quote(s).chars().map(escape).collect()
}
