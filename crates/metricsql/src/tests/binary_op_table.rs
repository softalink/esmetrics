//! Table rows generated from `binary_op_test.go` of the Go module.
use super::checks::{
    check_is_binary_op_bool_modifier_error, check_is_binary_op_bool_modifier_success, check_is_binary_op_error,
    check_is_binary_op_group_modifier_error, check_is_binary_op_group_modifier_success,
    check_is_binary_op_join_modifier_error, check_is_binary_op_join_modifier_success, check_is_binary_op_success,
};

#[test]
fn is_binary_op_success() {
    let f = check_is_binary_op_success;
    f("and");
    f("AND");
    f("unless");
    f("unleSS");
    f("==");
    f("!=");
    f(">=");
    f("<=");
    f("or");
    f("Or");
    f("+");
    f("-");
    f("*");
    f("/");
    f("%");
    f("atan2");
    f("^");
    f(">");
    f("<");
}

#[test]
fn is_binary_op_error() {
    let f = check_is_binary_op_error;
    f("foobar");
    f("=~");
    f("!~");
    f("=");
    f("<==");
    f("234");
}

#[test]
fn is_binary_op_group_modifier_success() {
    let f = check_is_binary_op_group_modifier_success;
    f("on");
    f("ON");
    f("oN");
    f("ignoring");
    f("IGnoring");
}

#[test]
fn is_binary_op_group_modifier_error() {
    let f = check_is_binary_op_group_modifier_error;
    f("off");
    f("by");
    f("without");
    f("123");
}

#[test]
fn is_binary_op_join_modifier_success() {
    let f = check_is_binary_op_join_modifier_success;
    f("group_left");
    f("group_right");
    f("group_LEft");
    f("GRoup_RighT");
}

#[test]
fn is_binary_op_join_modifier_error() {
    let f = check_is_binary_op_join_modifier_error;
    f("on");
    f("by");
    f("without");
    f("123");
}

#[test]
fn is_binary_op_bool_modifier_success() {
    let f = check_is_binary_op_bool_modifier_success;
    f("bool");
    f("bOOL");
    f("BOOL");
}

#[test]
fn is_binary_op_bool_modifier_error() {
    let f = check_is_binary_op_bool_modifier_error;
    f("on");
    f("by");
    f("without");
    f("123");
}
