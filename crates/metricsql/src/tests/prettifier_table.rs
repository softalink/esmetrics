//! Table rows generated from `prettifier_test.go` of the Go module.
use super::checks::{check_prettify_error, check_prettify_ok_parse_error, check_prettify_success};

#[test]
fn prettify_error() {
    let f = check_prettify_error;
    f("foo{");
    f("invalid query");
}

#[test]
fn prettify_ok_parse_error() {
    let f = check_prettify_ok_parse_error;
    f(r#"sum(rate(m{a="b"}[BAZ]))"#, r#"cannot find WITH template for "BAZ""#);
    f(r#"sum(rate(m{a="b"}[5m:BAZ]))"#, r#"cannot find WITH template for "BAZ""#);
    f(r#"sum(rate(m{a="b"}[BAZ:5s]))"#, r#"cannot find WITH template for "BAZ""#);
    f(r#"sum(rate(m{a="b"}[5m] offset BAZ))"#, r#"cannot find WITH template for "BAZ""#);
    f(
        "WITH (ru(freev, maxv) = bad_func1(maxv - bad_func_2(freev, 0), 0) / clamp_min(maxv, 0) * 100) ru(1,2)",
        r#"unsupported function "bad_func_2""#,
    );
    f(r#"with (f(x)=foo(m{a="z"+x})) f("abc")"#, r#"unsupported function "foo""#);
    f(r#"with (f(x) = "a" + x + "y" + "z") f(abc)"#, r#""x" must be string expression; got "abc""#);
}

#[test]
fn prettify_success() {
    let another = check_prettify_success;
    let same = |s: &str| check_prettify_success(s, s);
    same("foo");
    another(r#"{"foo"}"#, "foo");
    another(r#"{"3foo"}"#, r#"{"3foo"}"#);
    another(r#"{"foo", bar="baz"}"#, r#"foo{bar="baz"}"#);
    another(r#"{"foo", "bar"="baz"}"#, r#"foo{bar="baz"}"#);
    same(r#"foo{bar="baz"}"#);
    same(r#"foo{"3bar"="baz"}"#);
    another(r#"foo{"bar3"="baz"}"#, r#"foo{bar3="baz"}"#);
    same(r#""metr\"ic""#);
    same(r#"'metr"ic'"#);
    same(r#"{foo="bar","la\"bel"="val"}"#);
    same(r#"{"metr\\ic"}"#);
    same(r#"{"3foo", bar="baz"}"#);
    same(r#"foo{bar="baz",x="y" or q="w",r="t"}"#);
    same(r#"foo{bar="baz"} + rate(x{y="x"}[5m] offset 1h)"#);
    same(r#"{"3foobar_baz_namespace_pod_name_container_name_container_cpu_usage_seconds_total_sum_rate"}"#);
    same("foobar_baz:namespace_pod_name_container_name:container_cpu_usage_seconds_total:sum_rate");
    another(
        "foobar_baz:namespace_pod_name_container_name:container_cpu_usage_seconds_total:sum_rate{}",
        "foobar_baz:namespace_pod_name_container_name:container_cpu_usage_seconds_total:sum_rate",
    );
    another(
        r#"process_cpu_seconds_total{foo="bar",xjljljlkjopiwererrewre="asdfdsfdsfsdfdsfjkljlk"}"#,
        r#"process_cpu_seconds_total{
  foo="bar",xjljljlkjopiwererrewre="asdfdsfdsfsdfdsfjkljlk"
}"#,
    );
    another(
        r#"process_cpu_seconds_total{"3foo"="bar",xjljljlkjopiwererrewre="asdfdsfdsfsdfdsfjkljlk"}"#,
        r#"process_cpu_seconds_total{
  "3foo"="bar",xjljljlkjopiwererrewre="asdfdsfdsfsdfdsfjkljlk"
}"#,
    );
    another(
        r#"{"process_cpu_seconds_total", "foo"="bar",xjljljlkjopiwererrewre="asdfdsfdsfsdfdsfjkljlk"}"#,
        r#"process_cpu_seconds_total{
  foo="bar",xjljljlkjopiwererrewre="asdfdsfdsfsdfdsfjkljlk"
}"#,
    );
    another(
        r#"{"3process_cpu_seconds_total", "foo"="bar",xjljljlkjopiwererrewre="asdfdsfdsfsdfdsfjkljlk"}"#,
        r#"{
"3process_cpu_seconds_total", 
  foo="bar",xjljljlkjopiwererrewre="asdfdsfdsfsdfdsfjkljlk"
}"#,
    );
    another(
        r#"process_cpu_seconds_total{foo="bar",xjljljlkjopiwererrewre="asdfdsfdsfsdfdsfjkljlk",very_long_label_aaaaaaaaaaaaaaa="fdsfdsffdsfs"}"#,
        r#"process_cpu_seconds_total{
  foo="bar",
  xjljljlkjopiwererrewre="asdfdsfdsfsdfdsfjkljlk",
  very_long_label_aaaaaaaaaaaaaaa="fdsfdsffdsfs"
}"#,
    );
    another(
        r#"{foo="bar",xjljljlkjopiwererrewre="asdfdsfdsfsdfdsfjkljlk",very_long_label_aaaaaaaaaaaaaaa="fdsfdsffdsfs"}"#,
        r#"{
  foo="bar",
  xjljljlkjopiwererrewre="asdfdsfdsfsdfdsfjkljlk",
  very_long_label_aaaaaaaaaaaaaaa="fdsfdsffdsfs"
}"#,
    );
    another(
        r#"process_cpu_seconds_total{instance="foobar-baz",job="job1234567" or instance="lkjlkjlkjlkjlkjlkjlkjlkjlkjlk",job="lkjljlkjalkadsfdsffdsfdsfd",
		some_very_long_label="very_very_very_long_value_12397787_dfdfdfsds_dsffdfsf"}"#,
        r#"process_cpu_seconds_total{
  instance="foobar-baz",job="job1234567"
    or
  instance="lkjlkjlkjlkjlkjlkjlkjlkjlkjlk",
  job="lkjljlkjalkadsfdsffdsfdsfd",
  some_very_long_label="very_very_very_long_value_12397787_dfdfdfsds_dsffdfsf"
}"#,
    );
    another(
        r#"(sum(rate(process_cpu_seconds_total{instance="foo",job="bar"}[5m] offset 1h @ start())) by (x) / on(x) group_right(y) prefix "x" sum(rate(node_cpu_seconds_total{mode!="idle"}[5m]) keep_metric_names)) keep_metric_names"#,
        r#"(
  sum(
    rate(
      process_cpu_seconds_total{instance="foo",job="bar"}[5m] offset 1h @ start()
    )
  ) by(x)
    / on(x) group_right(y) prefix "x"
  sum(rate(node_cpu_seconds_total{mode!="idle"}[5m]) keep_metric_names)
) keep_metric_names"#,
    );
    another(
        r#"(sum(rate({"3process_cpu_seconds_total", instance="foo",job="bar"}[5m] offset 1h @ start())) by (x) / on(x) group_right(y) prefix "x" sum(rate(node_cpu_seconds_total{mode!="idle"}[5m]) keep_metric_names)) keep_metric_names"#,
        r#"(
  sum(
    rate(
      {"3process_cpu_seconds_total", instance="foo",job="bar"}[5m] offset 1h @ start()
    )
  ) by(x)
    / on(x) group_right(y) prefix "x"
  sum(rate(node_cpu_seconds_total{mode!="idle"}[5m]) keep_metric_names)
) keep_metric_names"#,
    );
    another(
        r#"process_cpu_seconds_total{aaaaaaaaaaaaaaaaaa="bbbbbb"} offset 5m + (rate(xxxxxxxxxxxxxxxx{yyyyyyyy="aaaaaaa"}) keep_metric_names)"#,
        r#"(process_cpu_seconds_total{aaaaaaaaaaaaaaaaaa="bbbbbb"} offset 5m)
  +
(rate(xxxxxxxxxxxxxxxx{yyyyyyyy="aaaaaaa"}) keep_metric_names)"#,
    );
    another(
        r#"process_cpu_seconds_total{aaaaaaaaaaaaaaaaaa="bbbbbb",cccccccccccccccccccccc!~"ddddddddddddddddddddddd"} offset 5m + (rate(xxxxxxxxxxxxxxxx{yyyyyyyy="aaaaaaa"}) keep_metric_names)"#,
        r#"(
  process_cpu_seconds_total{
    aaaaaaaaaaaaaaaaaa="bbbbbb",
    cccccccccccccccccccccc!~"ddddddddddddddddddddddd"
  } offset 5m
)
  +
(rate(xxxxxxxxxxxxxxxx{yyyyyyyy="aaaaaaa"}) keep_metric_names)"#,
    );
    another(
        r#"process_cpu_seconds_total{foo="bar",aaaaaaaaaaaaaaaaaaaaaaaa="bbbbbbbbbbbbbbbbbbbb",c="dddddddddddd"}[5m:3s] offset 5h3m @ 12345"#,
        r#"process_cpu_seconds_total{
  foo="bar",aaaaaaaaaaaaaaaaaaaaaaaa="bbbbbbbbbbbbbbbbbbbb",c="dddddddddddd"
}[5m:3s] offset 5h3m @ 12345"#,
    );
    another(
        r#"process_cpu_seconds_total{foo="bar",aaaaaaaaaaaaaaaaaaaaaaaa="bbbbbbbbbbbbbbbbbbbb",ccccccccccccccc="dddddddddddd"}[5m:3s] offset 5h3m @ 12345"#,
        r#"process_cpu_seconds_total{
  foo="bar",
  aaaaaaaaaaaaaaaaaaaaaaaa="bbbbbbbbbbbbbbbbbbbb",
  ccccccccccccccc="dddddddddddd"
}[5m:3s] offset 5h3m @ 12345"#,
    );
    another(
        r#"sum without(x,y) (process_cpu_seconds_total{foo="bar",aaaaaaaaaaaaaaaaaaaaaaaa="bbbbbbbbbbbbbbbbbbbb",c="dddddddddddd"}[5m:3s] offset 5h3m @ 12345)"#,
        r#"sum(
  process_cpu_seconds_total{
    foo="bar",aaaaaaaaaaaaaaaaaaaaaaaa="bbbbbbbbbbbbbbbbbbbb",c="dddddddddddd"
  }[5m:3s] offset 5h3m @ 12345
) without(x,y)"#,
    );
    another(
        r#"clamp_min(process_cpu_seconds_total{aaaaaaaaaaaaaaaaaaaaaaaaa="bbbb",cccccc="dddd",ppppppppppppppppppppppppp=~"xxxxxxx"}, 123, "456")"#,
        r#"clamp_min(
  process_cpu_seconds_total{
    aaaaaaaaaaaaaaaaaaaaaaaaa="bbbb",
    cccccc="dddd",
    ppppppppppppppppppppppppp=~"xxxxxxx"
  },
  123,
  "456"
)"#,
    );
    same(
        r#""aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa""#,
    );
    same(r#"WITH (x = {a="b"}) x"#);
    same(r#"WITH (x = {a="b"}) {x,y="z"}"#);
    same(r#"WITH (x = {a="b"}) {y="z",x}"#);
    same(r#"WITH (x = {a="b"}) x{y="z"}"#);
    same(r#"WITH (f(s) = {x="foo"+s+"bar"}) f("x")"#);
    same(r#"WITH (x = sum(rate({a="b"}[1m]))) x"#);
    another(
        r#"with (f(a)=foo{a,qw="ert"}, x = process_cpu_seconds_total{aaaaaaaaaaaaaaaaaaaaaaaaa="bbbb",cccccc="dddd",ppppppppppppppppppppppppp=~"xxxxxxx"}, y=f({ab="cde"}) + efg{h="j"}) x + sum(y)"#,
        r#"WITH (
  f(a) = foo{a,qw="ert"},
  x = (
    process_cpu_seconds_total{
      aaaaaaaaaaaaaaaaaaaaaaaaa="bbbb",
      cccccc="dddd",
      ppppppppppppppppppppppppp=~"xxxxxxx"
    }
  ),
  y = f({ab="cde"}) + efg{h="j"},
)
x + sum(y)"#,
    );
    another(
        r#"with ( x = (a{b="c"})  + (with (q=we{rt="z"}) q)) ((abc) / x) + (with(rt=234+234) 2*rt+ poasdfklkjlkjfdsfjklfdfdsfdsfddfsfd)"#,
        r#"WITH (
  x = a{b="c"} + WITH (q = we{rt="z"}) q,
)
(abc / x) + WITH (rt = 234 + 234) (2 * rt) + poasdfklkjlkjfdsfjklfdfdsfdsfddfsfd"#,
    );
    another(
        r#"WITH(BAR=1m,x(BAZ)=sum(rate({a="b"}[BAR:BAZ])) offset BAR) x"#,
        r#"WITH (BAR = 1m, x(BAZ) = sum(rate({a="b"}[BAR:BAZ])) offset BAR) x"#,
    );
    same(r#"WITH (f(x) = abc{x}, z = f({foo="bar"})) z"#);
    same(r#"count({__name__=~"node_arp_entries|node_cooling_device_cur_state"})"#);
    same(r#"{__name__=~"foo|bar"}"#);
    same(r#"{__name__!~"foo|bar"}"#);
    same(r#"sum({__name__=~"metric.*"})"#);
    another(r#"{__name__="foo"}"#, "foo");
    another(r#"{__name__="foo",bar="baz"}"#, r#"foo{bar="baz"}"#);
    another("10 - (3 + 3 + 4)", "10 - ((3 + 3) + 4)");
}
