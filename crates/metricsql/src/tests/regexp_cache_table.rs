//! Table rows generated from `regexp_cache_test.go` of the Go module.
use super::checks::check_regexp_cache;

#[test]
fn regexp_cache() {
    let f = check_regexp_cache;
    f(10, &["a", "b", "c"], 3, 3);
    f(2, &["a", "b", "c"], 3, 3);
    f(2, &["a", "b", "c", "d"], 3, 3);
    f(1, &["a", "b", "c"], 2, 2);
    f(2, &["abcd", "efgh", "ijkl"], 1, 4);
    f(2, &["123", "fd{456", "789"], 1, 3);
    f(9, &["123", "fd{456", "789"], 3, 12);
    f(12, &["123", "fd{456", "789"], 3, 12);
    f(15, &["123", "fd{456", "789"], 3, 12);
    f(100, &["abc", "abc", "abc"], 1, 3);
    f(100, &["abc", "def", "abc", "def"], 2, 6);
}
