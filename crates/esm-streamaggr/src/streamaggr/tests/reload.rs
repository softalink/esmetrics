// Generated from Go's tests by a script; the rows are unchanged.

pub fn cases(f: &mut dyn FnMut(&str, &str, &str)) {
    f("", "", "");

    // identical configs
    f(
        r#"
- interval: 1m
  outputs: [last]
"#,
        r#"
- interval: 1m
  outputs: [last]
"#,
        "1",
    );

    // changed config
    f(
        r#"
- interval: 1m
  outputs: [last]
"#,
        r#"
- interval: 5m
  outputs: [last]
"#,
        "0",
    );

    // added config
    f(
        r#"
- interval: 1m
  outputs: [last]
"#,
        r#"
- interval: 1m
  outputs: [last]
- interval: 1m
  outputs: [max]
"#,
        "10",
    );

    // removed config
    f(
        r#"
- interval: 1m
  outputs: [last]
- interval: 1m
  outputs: [max]
"#,
        r#"
- interval: 1m
  outputs: [last]
"#,
        "1",
    );

    // changed the second config
    f(
        r#"
- interval: 1m
  outputs: [max]
- interval: 2m
  outputs: [max]
- interval: 3m
  outputs: [max]
"#,
        r#"
- interval: 1m
  outputs: [max]
- interval: 2m
  outputs: [min]
- interval: 3m
  outputs: [max]
"#,
        "101",
    );

    // changed positions, aggregators aren't reused
    f(
        r#"
- interval: 1m
  outputs: [max]
- interval: 2m
  outputs: [max]
"#,
        r#"
- interval: 2m
  outputs: [max]
- interval: 1m
  outputs: [max]
"#,
        "00",
    );
}
