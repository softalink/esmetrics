//! Functions implementing the binary operators (the `binaryop` package).
use crate::go_math;

/// Returns true of left == right.
pub fn eq(left: f64, right: f64) -> bool {
    // Special handling for nan == nan.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/150 .
    if left.is_nan() {
        return right.is_nan();
    }
    left == right
}

/// Returns true of left != right.
pub fn neq(left: f64, right: f64) -> bool {
    // Special handling for comparison with nan.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/150 .
    if left.is_nan() {
        return !right.is_nan();
    }
    if right.is_nan() {
        return true;
    }
    left != right
}

/// Returns true of left > right
pub fn gt(left: f64, right: f64) -> bool {
    left > right
}

/// Returns true if left < right
pub fn lt(left: f64, right: f64) -> bool {
    left < right
}

/// Returns true if left >= right
pub fn gte(left: f64, right: f64) -> bool {
    left >= right
}

/// Returns true if left <= right
pub fn lte(left: f64, right: f64) -> bool {
    left <= right
}

/// Returns left + right
pub fn plus(left: f64, right: f64) -> f64 {
    left + right
}

/// Returns left - right
pub fn minus(left: f64, right: f64) -> f64 {
    left - right
}

/// Returns left * right
pub fn mul(left: f64, right: f64) -> f64 {
    left * right
}

/// Returns left / right
pub fn div(left: f64, right: f64) -> f64 {
    left / right
}

/// Returns mod(left, right) (`binaryop.Mod`)
pub fn modulo(left: f64, right: f64) -> f64 {
    left % right
}

/// Returns pow(left, right) if left is not NaN. Otherwise NaN is returned.
pub fn pow(left: f64, right: f64) -> f64 {
    // special case for NaN^any
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/7359
    if left.is_nan() {
        return f64::NAN;
    }
    go_math::pow(left, right)
}

/// Returns atan2(left, right)
pub fn atan2(left: f64, right: f64) -> f64 {
    go_math::atan2(left, right)
}

/// Returns left or right if left is NaN.
pub fn default(left: f64, right: f64) -> f64 {
    if left.is_nan() { right } else { left }
}

/// Returns left if right is not NaN. Otherwise NaN is returned (`binaryop.If`).
pub fn if_(left: f64, right: f64) -> f64 {
    if right.is_nan() { f64::NAN } else { left }
}

/// Returns left if right is NaN. Otherwise NaN is returned.
pub fn ifnot(left: f64, right: f64) -> f64 {
    if right.is_nan() { left } else { f64::NAN }
}

/// Returns left if left and right is not NaN. Otherwise, NaN is returned.
pub fn and(left: f64, right: f64) -> f64 {
    if left.is_nan() || right.is_nan() { f64::NAN } else { left }
}

/// Returns the first non-NaN item. If both left and right are NaN, it returns NaN.
pub fn or(left: f64, right: f64) -> f64 {
    if !left.is_nan() { left } else { right }
}
