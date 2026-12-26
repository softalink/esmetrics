//! Ordinary queries are parsed on the calling thread, deeply nested ones on a thread with a big stack.
use crate::parser::{MAX_DEPTH, THREADS_STARTED};
use crate::{optimize, parse, prettify, pushdown_binary_op_filters};

fn threads_started(f: impl FnOnce()) -> usize {
    let before = THREADS_STARTED.get();
    f();
    THREADS_STARTED.get() - before
}

/// Runs `f` on a thread whose stack is smaller than the default one of 2 MiB.
fn on_small_stack(f: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new().stack_size(1 << 20).spawn(f).unwrap();
    thread.join().unwrap();
}

#[test]
fn ordinary_queries_start_no_thread() {
    let long = format!("sum(rate(foo{{instance=~\"{}\"}}[5m])) by (job) + bar", "host|".repeat(70));
    let queries = [
        "sum(rate(foo[5m])) by (instance)",
        "sum(rate(foo[5m])) without (instance)",
        r#"WITH (x = {a="b"}) sum(foo{x})"#,
        r#"WITH (f(q) = sum(rate(q[5m])) without (cpu)) f(a) / f(b{x="y"}) * 100"#,
        long.as_str(),
    ];
    for q in queries {
        let n = threads_started(|| {
            let e = parse(q).unwrap();
            let Some(crate::Expr::Metric(me)) = parse(r#"{x="y"}"#).ok() else { panic!("not a selector") };
            optimize(&e);
            pushdown_binary_op_filters(&e, &me.label_filterss[0]);
            prettify(q).unwrap();
        });
        assert_eq!(n, 0, "unexpected threads for {q}");
    }
}

/// Queries of the given depth of every kind of nesting.
fn nested_queries(n: usize) -> [String; 8] {
    [
        format!("{}a{}", "(".repeat(n), ")".repeat(n)),
        format!("{}a{}", "abs(".repeat(n), ")".repeat(n)),
        format!("{}a", "-".repeat(n)),
        format!("a{}", " ^ a".repeat(n)),
        // The templates expand into a tree much deeper than the query.
        format!(
            "WITH (f0(q) = abs(abs(abs(abs(q)))), {}) f{}(a)",
            (1..n / 4).map(|i| format!("f{i}(q) = f{}(abs(abs(abs(q))))", i - 1)).collect::<Vec<_>>().join(", "),
            (n / 4).max(1) - 1
        ),
        // A chain of templates referring to each other.
        format!("WITH (x0 = a, {}) x{n}", (1..=n).map(|i| format!("x{i} = x{}", i - 1)).collect::<Vec<_>>().join(", ")),
        format!("{}a", "WITH (x = b) ".repeat(n)),
        // Nested chains make the tree deeper than the nesting of the parser.
        format!("{}a{}", "(".repeat(n / 10), " + a + a + a + a + a + a + a + a + a + a)".repeat(n / 10)),
    ]
}

#[test]
fn nested_queries_fit_the_stack() {
    on_small_stack(|| {
        // Around the limit of parsing on the calling thread, and deeper.
        for n in [8, 40, 90, 100, 110, 200, 1000, 1900] {
            for q in nested_queries(n) {
                let parsed = parse(&q);
                if n <= 200 {
                    parsed.unwrap_or_else(|err| panic!("cannot parse {q}: {err}"));
                    prettify(&q).unwrap();
                }
            }
        }
        let q = format!("{}a{}", "(".repeat(MAX_DEPTH), ")".repeat(MAX_DEPTH));
        let err = parse(&q).unwrap_err().to_string();
        assert!(err.contains("the maximum depth is 2000"), "{err}");
    });
}
