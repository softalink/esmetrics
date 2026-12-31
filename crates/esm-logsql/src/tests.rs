use serde_json::Value;

use super::*;

/// 2025-01-01T00:00:00Z.
const TIMESTAMP: i64 = 1_735_689_600_000_000_000;

/// Compares the parser with the results of Go for the queries in `path`. Each line holds the query and either
/// the error, or the printed query, its labels and whether it has a global time filter.
fn check(path: &str) {
    let data = std::fs::read_to_string(path).unwrap();
    let mut failures = Vec::new();
    for line in data.lines() {
        let want: Vec<Value> = serde_json::from_str(line).unwrap();
        let s = want[0].as_str().unwrap();
        let got = match parse_stats_query(s, TIMESTAMP) {
            Err(e) => vec![want[0].clone(), e.into()],
            Ok(q) => {
                let labels = q.get_stats_labels().unwrap();
                vec![want[0].clone(), q.to_string().into(), labels.into(), q.has_global_time_filter().into()]
            }
        };
        // `esm_util::timeutil::parse_time_at` has shorter texts for invalid times than Go.
        let is_time_error = want.len() == 2 && want[1].as_str().is_some_and(|e| e.contains("parsing time"));
        if got != want && !(is_time_error && got.len() == 2) {
            failures.push(format!("query: {s}\n  got:  {got:?}\n  want: {want:?}"));
        }
    }
    let n = failures.len();
    failures.truncate(25);
    assert!(n == 0, "{n} failures:\n{}", failures.join("\n"));
}

#[test]
fn parses_queries_like_go() {
    check(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/queries.jsonl"));
    if let Ok(path) = std::env::var("LOGSQL_QUERIES") {
        check(&path);
    }
}

#[test]
fn printed_queries_parse_to_themselves() {
    let data = include_str!("../testdata/queries.jsonl");
    for line in data.lines() {
        let want: Vec<Value> = serde_json::from_str(line).unwrap();
        // Durations with fractional seconds are rounded each time, as in Go.
        if want.len() > 2 && !line.contains("time_window 90061001ms") {
            let printed = want[1].as_str().unwrap();
            assert_eq!(parse_query_at_timestamp(printed, TIMESTAMP).unwrap().to_string(), printed);
        }
    }
}

#[test]
fn deep_nesting_is_an_error() {
    let n = 100_000;
    for s in [
        format!("{}a{} | count()", "(".repeat(n), ")".repeat(n)),
        format!("{}a | count()", "!".repeat(n)),
        format!("* | count() x | math {}x", "- ".repeat(n)),
        format!("* | count() x | math {}1{}", "(".repeat(n), ")".repeat(n)),
        format!("* | count() x | math x{}", " + 1".repeat(n)),
        format!("{}a{} | count()", "x:in(".repeat(n), "| fields a)".repeat(n)),
    ] {
        assert!(parse_stats_query(&s, 0).is_err());
    }
}
