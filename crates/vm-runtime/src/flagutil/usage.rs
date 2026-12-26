//! `/flags` output and the `-help` text.
use std::fmt::Write;

use super::{all_flags, is_secret_flag};
use crate::gofmt::quote;

/// `WriteFlags`: appends `-name="value"` lines for all the explicitly set flags.
pub fn write_flags(out: &mut String) {
    for (name, flag) in all_flags() {
        if flag.is_set() {
            let value = if is_secret_flag(&name.to_lowercase()) { "secret".to_owned() } else { flag.value_string() };
            // Writing to a String cannot fail.
            let _ = writeln!(out, "-{name}={}", quote(&value));
        }
    }
}

/// `flag.PrintDefaults`.
pub fn print_defaults() -> String {
    let mut out = String::new();
    for (name, flag) in all_flags() {
        let start = out.len();
        let _ = write!(out, "  -{name}");
        let usage = flag.usage();
        // A back-quoted word in the usage names the value, as in `flag.UnquoteUsage`.
        let mut quoted = usage.splitn(3, '`');
        let (type_name, usage) = match (quoted.next(), quoted.next(), quoted.next()) {
            (Some(head), Some(word), Some(tail)) => (word, format!("{head}{word}{tail}")),
            _ => (flag.type_name(), usage.clone()),
        };
        if !type_name.is_empty() {
            let _ = write!(out, " {type_name}");
        }
        out.push_str(if out.len() - start <= 4 { "\t" } else { "\n    \t" });
        out.push_str(&usage.replace('\n', "\n    \t"));
        out.push_str(&flag.default_note());
        out.push('\n');
    }
    out
}

/// Whether `-h` or `-help` is among `args`.
pub fn has_help_flag(args: &[String]) -> bool {
    args.iter().any(|a| {
        let Some(body) = a.strip_prefix('-') else { return false };
        matches!(body.strip_prefix('-').unwrap_or(body), "h" | "help")
    })
}

/// `flagutil.Usage`: prints `s`, and the description of all the flags if `-help` is passed.
pub fn usage(s: &str) {
    let mut args = std::env::args();
    let program = args.next().unwrap_or_default();
    eprintln!("{s}");
    if has_help_flag(&args.collect::<Vec<_>>()) {
        eprint!("{}", print_defaults());
    } else {
        eprintln!("Run \"{program} -help\" in order to see the description for all the available flags");
    }
}
