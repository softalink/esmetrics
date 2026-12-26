//! The `Example*` functions of the Go module, using the public API only.
use metricsql::{Expr, expand_with_exprs, parse};

#[test]
fn example_parse() {
    let expr = parse(r#"sum(rate(foo{bar="baz"}[5m])) by (x,y)"#).expect("parse error");
    let mut out = format!("parsed expr: {expr}\n");

    let Expr::AggrFunc(ae) = &expr else { panic!("want an aggregate function") };
    let mut modifier = String::new();
    ae.modifier.append_string(&mut modifier);
    out += &format!("aggr func: name={}, arg={}, modifier={modifier}\n", ae.name, ae.args[0]);

    let Expr::Func(fe) = &ae.args[0] else { panic!("want a function") };
    out += &format!("func: name={}, arg={}\n", fe.name, fe.args[0]);

    let Expr::Rollup(re) = &fe.args[0] else { panic!("want a rollup") };
    let mut window = String::new();
    if let Some(d) = &re.window {
        d.append_string(&mut window);
    }
    out += &format!("rollup: expr={}, window={window}\n", re.expr);

    let Expr::Metric(me) = &*re.expr else { panic!("want a metric") };
    let (mut filter1, mut filter2) = (String::new(), String::new());
    me.label_filterss[0][0].append_string(&mut filter1);
    me.label_filterss[0][1].append_string(&mut filter2);
    out += &format!("metric: labelFilter1={filter1}, labelFilter2={filter2}");

    assert_eq!(
        out,
        r#"parsed expr: sum(rate(foo{bar="baz"}[5m])) by(x,y)
aggr func: name=sum, arg=rate(foo{bar="baz"}[5m]), modifier=by(x,y)
func: name=rate, arg=foo{bar="baz"}[5m]
rollup: expr=foo{bar="baz"}, window=5m
metric: labelFilter1=__name__="foo", labelFilter2=bar="baz""#
    );
}

#[test]
fn example_expand_with_exprs() {
    // mql can contain arbitrary MetricsQL extensions - see https://docs.victoriametrics.com/victoriametrics/metricsql/
    let mql = r#"WITH (
        commonFilters = {job="$job", instance="$instance"},
        f(a, b) = 100*(a/b),
    )
    f(disk_free_bytes{commonFilters}, disk_total_bytes{commonFilters})"#;

    // Convert mql to PromQL
    let pql = expand_with_exprs(mql).expect("cannot expand with expressions");

    assert_eq!(
        pql,
        r#"100 * (disk_free_bytes{job="$job",instance="$instance"} / disk_total_bytes{job="$job",instance="$instance"})"#
    );
}
