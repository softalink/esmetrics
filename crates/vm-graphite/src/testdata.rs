//! The table rows of the Go tests, written by `testdata/dump_tests.py`.

use serde_json::Value;

const ROWS: &str = include_str!("../testdata/go_tests.jsonl");

/// Returns the args of every call of the table closure `func` of the Go test `test`, checking
/// that there are `count` of them.
pub(crate) fn rows(test: &str, func: &str, count: usize) -> Vec<Vec<Value>> {
    let rows: Vec<Vec<Value>> = ROWS
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).expect("invalid test data"))
        .filter(|row| row["test"] == test && row["fn"] == func)
        .map(|row| row["args"].as_array().expect("args").clone())
        .collect();
    assert_eq!(rows.len(), count, "unexpected number of rows of {test}");
    rows
}

pub(crate) fn str(v: &Value) -> &str {
    v.as_str().expect("expecting a string")
}

/// A Go `[]string`, which may be nil.
pub(crate) fn strings(v: &Value) -> Vec<String> {
    v.as_array().map_or_else(Vec::new, |a| a.iter().map(|x| str(x).to_owned()).collect())
}
