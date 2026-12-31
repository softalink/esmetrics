//! Go's `fmt.Sprint`, `fmt.Sprintln` and `fmt.Sprintf`.

mod printf;

pub use esm_runtime::gofmt::format_float;

use printf::Printer;

use crate::value::{Kind, Value};

/// `fmt.Sprint`: spaces are added between operands when neither is a string.
pub fn sprint(args: &[Value]) -> String {
    let mut p = Printer::default();
    let is_string = |v: &Value| v.kind() == Kind::String;
    for (i, arg) in args.iter().enumerate() {
        if i > 0 && !is_string(arg) && !is_string(&args[i - 1]) {
            p.out.push(' ');
        }
        p.print(arg, 'v');
    }
    p.out
}

/// `fmt.Sprintln`.
pub fn sprintln(args: &[Value]) -> String {
    let mut p = Printer::default();
    for (i, arg) in args.iter().enumerate() {
        if i > 0 {
            p.out.push(' ');
        }
        p.print(arg, 'v');
    }
    p.out.push('\n');
    p.out
}

/// `fmt.Sprintf`.
pub fn sprintf(format: &str, args: &[Value]) -> String {
    let mut p = Printer::default();
    p.printf(format, args);
    p.out
}
