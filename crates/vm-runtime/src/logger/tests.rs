use super::*;

#[test]
fn formats_utc_timestamps() {
    assert_eq!(format_utc_millis(0), "1970-01-01T00:00:00.000Z");
    assert_eq!(format_utc_millis(1_709_210_096_789), "2024-02-29T12:34:56.789Z");
    assert_eq!(format_utc_millis(-1), "1969-12-31T23:59:59.999Z");
}

#[test]
fn format_log_message() {
    let f = |max: usize, literal: &str, args: Arguments<'_>, want: &str| {
        assert_eq!(super::format_log_message(max, literal, args), want);
    };
    // Zero format args
    f(1, "foobar", format_args!("foobar"), "foobar");
    // Format args not exceeding the maxArgLen
    // Literal arguments would be folded into the format string, hence the variables.
    let (n, bar, baz, err) = (123, "bar".to_owned(), "baz".to_owned(), anyhow::anyhow!("abc"));
    f(3, "foo: {}, {}, {}, {}", format_args!("foo: {}, {}, {}, {}", n, bar, baz, err), "foo: 123, bar, baz, abc");
    // Format args exceeding the maxArgLen. The second one stands for Go's `%q`, which quotes before shortening.
    let quoted = crate::gofmt::quote("foo bar baz");
    let (long, short) = ("abcde".to_owned(), "xx".to_owned());
    f(4, "foo: {}, {}, {}", format_args!("foo: {}, {}, {}", long, quoted, short), r#"foo: a..e, "..", xx"#);
}

#[test]
fn limits_messages_per_second() {
    let mut limit = LogLimit::default();
    assert_eq!(limit.check("a", 0).as_deref(), Some(""));
    let start = crate::clock::now_secs();
    let results: Vec<_> = (0..4).map(|_| limit.check("a", 2)).collect();
    // Crossing a second boundary resets the window, so only check within one.
    if crate::clock::now_secs() == start {
        let suppressing = "suppressing log message with rate limit=2: ".to_owned();
        assert_eq!(results, [Some(String::new()), Some(String::new()), Some(suppressing), None]);
    }
}

#[test]
fn formats_lines() {
    let mut cfg = Config::DEFAULT;
    let line = |cfg: &Config| format_line(cfg, Level::Warn, "a \"b\"", "x.rs:1", 0);
    assert_eq!(line(&cfg), "1970-01-01T00:00:00.000Z\twarn\tx.rs:1\ta \"b\"\n");
    cfg.json = true;
    cfg.fields[3] = "message".into();
    assert_eq!(
        line(&cfg),
        "{\"ts\":\"1970-01-01T00:00:00.000Z\",\"level\":\"warn\",\"caller\":\"x.rs:1\",\"message\":\"a \\\"b\\\"\"}\n"
    );
    cfg.timestamps = false;
    assert_eq!(line(&cfg), "{\"level\":\"warn\",\"caller\":\"x.rs:1\",\"message\":\"a \\\"b\\\"\"}\n");
}
