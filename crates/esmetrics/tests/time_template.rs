//! Port of the helper for test data in Go's `app/victoria-metrics/test/parser.go`, which no program uses.
use esm_util::timeutil::parse_go_duration;
use regex::{Captures, Regex};

const NANOS_PER_SEC: i64 = 1_000_000_000;

/// Substitutes `{TIME_*}` in `s` with the time `now`, in nanoseconds since the epoch.
fn populate_time_tpl(s: &str, now: i64) -> String {
    let re = Regex::new(r#""?\{(TIME[^}]*)\}"?"#).unwrap();
    let replace = |c: &Captures| {
        let (pattern, offset) = c[1].split_once('-').unwrap_or((&c[1], "0s"));
        let t = now - parse_go_duration(offset.trim()).unwrap_or_else(|e| panic!("cannot parse {offset:?}: {e}"));
        let secs = t.div_euclid(NANOS_PER_SEC);
        match pattern.trim() {
            "TIME_S" => secs,
            "TIME_MSZ" => secs * 1000,
            "TIME_MS" => t / 1_000_000,
            "TIME_NS" => t,
            other => panic!("unknown time pattern {other}"),
        }
        .to_string()
    };
    re.replace_all(s, replace).into_owned()
}

/// Named like the Go package, so `tools/test_manifest.py` finds the test.
mod test {
    use super::*;

    #[test]
    fn populate_time_tpl_string() {
        // 2006-01-02T15:04:05Z
        let now = 1_136_214_245 * NANOS_PER_SEC;
        for (s, expected) in [
            ("", ""),
            ("{TIME_S}", "1136214245"),
            (
                "now: {TIME_S}, past 30s: {TIME_MS-30s}, now: {TIME_S}",
                "now: 1136214245, past 30s: 1136214215000, now: 1136214245",
            ),
            (
                "now: {TIME_MS}, past 30m: {TIME_MSZ-30m}, past 2h: {TIME_NS-2h}",
                "now: 1136214245000, past 30m: 1136212445000, past 2h: 1136207045000000000",
            ),
        ] {
            assert_eq!(populate_time_tpl(s, now), expected);
        }
    }
}
