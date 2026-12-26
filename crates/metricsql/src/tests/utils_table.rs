//! Table rows generated from `utils_test.go` of the Go module.
use super::checks::{
    check_expand_with_exprs_error, check_expand_with_exprs_success, check_is_likely_invalid,
    check_is_supported_function, check_visit_all,
};

#[test]
fn expand_with_exprs_success() {
    let f = check_expand_with_exprs_success;
    f("1", "1");
    f("foobar", "foobar");
    f("with (x = 1) x+x", "2");
    f("with (f(x) = x*x) 3+f(2)+2", "9");
}

#[test]
fn expand_with_exprs_error() {
    let f = check_expand_with_exprs_error;
    f("");
    f("  with (");
}

#[test]
fn visit_all() {
    let f = check_visit_all;
    f("123", "123,");
    f("1+2", "3,");
    f("1+a", "1,a,(),(),1 + a,");
    f(
        "avg(a<b+1, sum(x) by (y))",
        "a,b,1,(),(),b + 1,(),(),a < (b + 1),x,by(y),sum(x) by(y),(),avg(a < (b + 1), sum(x) by(y)),",
    );
    f(
        r#"a + on() group_left() prefix "foo" b"#,
        r#"a,b,on(),group_left(),"foo",a + on() group_left() prefix "foo" b,"#,
    );
    f("x[1s]", "x,1s,x[1s],");
    f("x[1h:5m] offset 5s @ 10s", "x,1h,5m,5s,10s,x[1h:5m] offset 5s @ 10s,");
}

#[test]
fn is_likely_invalid() {
    let f = check_is_likely_invalid;
    f("1", false);
    f(r#"foo{bar="baz"}"#, false);
    f("rate(foo)", false);
    f("timestamp(foo)", false);
    f("foo[5m]", false);
    f("1 + foo[5m]", false);
    f("rate(foo[5s])", false);
    f(r#"rate(foo{bar=~"baz"}[5s])"#, false);
    f(r#"rate(foo{bar=~"baz"}[5s] offset 1h)"#, false);
    f("sum_over_time((up > 0)[5m:1s])", false);
    f("sum_over_time((up > 0)[5m:])", false);
    f("rate(sum(foo)[5m:3s])", false);
    f("rate(sum(foo)[5m:])", false);
    f("sum_over_time((up > 0)[5m])", true);
    f("rate(sum(foo)[5m])", true);
    f("sum by (job) (foo == bool 0)[24h]", true);
    f("sum(foo)[5m]", true);
    f("(foo + bar)[5m]", true);
    f("1 + sum(foo)[5m]", true);
    f("(foo offset 1h)[5m]", true);
    f("timestamp(sum(foo)[5m])", true);
    f("timestamp(sum(foo)[5m:])", false);
    f("foo[5m] offset 1h", false);
    f("sum by (job) (foo == bool 0)[24h:]", false);
    f("sum by (job) (foo == bool 0)[24h:1m]", false);
    f(r#"rate(foo{bar=~"baz"}[5m:1s])"#, false);
    f(r#"rate(foo{bar=~"baz"}[5m:1s] offset 1h)"#, false);
    f("timestamp(sum(foo))", false);
    f("sum(foo)", false);
    f("sum(rate(foo))", false);
    f("abs(foo)", false);
    f("sum(abs(foo))", false);
    f("rate(sum(foo))", true);
    f("rate(abs(foo))", true);
    f("rate(1)", true);
    f("rate(foo + bar)", true);
    f("rate(rate(foo))", true);
    f(r#"1 + rate(label_set(foo, "bar", "baz"))"#, true);
    f("rate(sum(foo) offset 5m)", true);
    f("quantile_over_time(foo)", false);
}

#[test]
fn is_supported_function() {
    let f = check_is_supported_function;
    f("", true);
    f("union", true);
    f("rate", true);
    f("RATE", true);
    f("Increase", true);
    f("ceil", true);
    f("histogram_QUANTILe", true);
    f("sum", true);
    f("aVG", true);
    f("foo", false);
    f("BAR", false);
}
