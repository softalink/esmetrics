//! Table rows generated from `aggr_test.go` of the Go module.
use super::checks::{check_is_aggr_func_modifier_error, check_is_aggr_func_modifier_success};

#[test]
fn is_aggr_func_modifier_success() {
    let f = check_is_aggr_func_modifier_success;
    f("by");
    f("BY");
    f("without");
    f("Without");
}

#[test]
fn is_aggr_func_modifier_error() {
    let f = check_is_aggr_func_modifier_error;
    f("byfix");
    f("on");
    f("ignoring");
}
