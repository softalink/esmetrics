//! Binary operators and their modifiers (`binary_op.go`).
use crate::binaryop;
use crate::gostr::to_lower;

/// Returns the priority of a binary operator given in lower case, or `None` if it isn't one.
fn priority(op: &str) -> Option<i8> {
    // See https://prometheus.io/docs/prometheus/latest/querying/operators/#binary-operator-precedence
    Some(match op {
        // New ops for MetricsQL
        "default" => -1,
        "if" | "ifnot" => 0,
        "or" => 1,
        "and" | "unless" => 2,
        // cmp ops
        "==" | "!=" | "<" | ">" | "<=" | ">=" => 3,
        "+" | "-" => 4,
        // atan2: see https://github.com/prometheus/prometheus/pull/9248
        "*" | "/" | "%" | "atan2" => 5,
        "^" => 6,
        _ => return None,
    })
}

/// All the operators, longest first.
const BINARY_OPS: [&str; 19] = [
    "default", "unless", "atan2", "ifnot", "and", "==", "!=", ">=", "<=", "or", "if", "+", "-", "*", "/", "%", "^",
    ">", "<",
];

pub(crate) fn is_binary_op(op: &str) -> bool {
    priority(&to_lower(op)).is_some()
}

pub(crate) fn is_set_operator(op: &str) -> bool {
    matches!(&*to_lower(op), "and" | "or" | "unless" | "if" | "ifnot" | "default")
}

pub(crate) fn binary_op_priority(op: &str) -> i8 {
    priority(&to_lower(op)).unwrap_or(0)
}

pub(crate) fn scan_binary_op_prefix(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    BINARY_OPS
        .iter()
        .find(|op| b.get(..op.len()).is_some_and(|p| p.eq_ignore_ascii_case(op.as_bytes())))
        .map(|op| op.len())
}

pub(crate) fn is_right_associative_binary_op(op: &str) -> bool {
    op == "^"
}

/// See <https://prometheus.io/docs/prometheus/latest/querying/operators/#vector-matching>
pub(crate) fn is_binary_op_group_modifier(s: &str) -> bool {
    matches!(&*to_lower(s), "on" | "ignoring")
}

pub(crate) fn is_binary_op_join_modifier(s: &str) -> bool {
    matches!(&*to_lower(s), "group_left" | "group_right")
}

pub(crate) fn is_binary_op_bool_modifier(s: &str) -> bool {
    to_lower(s) == "bool"
}

pub(crate) fn is_binary_op_fill_modifier(s: &str) -> bool {
    matches!(&*to_lower(s), "fill" | "fill_left" | "fill_right")
}

/// Returns true if `op` is comparison operator such as `==`, `!=`, etc.
pub fn is_binary_op_cmp(op: &str) -> bool {
    matches!(op, "==" | "!=" | ">" | "<" | ">=" | "<=")
}

pub(crate) fn is_binary_op_logical_set(op: &str) -> bool {
    matches!(&*to_lower(op), "and" | "or" | "unless")
}

/// Evaluates a constant expression. `op` must be a binary operator.
pub(crate) fn binary_op_eval_number(op: &str, left: f64, right: f64, is_bool: bool) -> f64 {
    let op = to_lower(op);
    if is_binary_op_cmp(&op) {
        let cf: fn(f64, f64) -> bool = match &*op {
            "==" => binaryop::eq,
            "!=" => binaryop::neq,
            ">" => binaryop::gt,
            "<" => binaryop::lt,
            ">=" => binaryop::gte,
            _ => binaryop::lte,
        };
        let ok = cf(left, right);
        if is_bool {
            return if ok { 1.0 } else { 0.0 };
        }
        return if ok { left } else { f64::NAN };
    }
    let f: fn(f64, f64) -> f64 = match &*op {
        "+" => binaryop::plus,
        "-" => binaryop::minus,
        "*" => binaryop::mul,
        "/" => binaryop::div,
        "%" => binaryop::modulo,
        "atan2" => binaryop::atan2,
        "^" => binaryop::pow,
        "and" => binaryop::and,
        "or" => binaryop::or,
        "default" => binaryop::default,
        "if" => binaryop::if_,
        "ifnot" => binaryop::ifnot,
        // unless
        _ => return f64::NAN,
    };
    f(left, right)
}
