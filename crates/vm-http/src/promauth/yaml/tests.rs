use super::*;

fn field(src: &str) -> Yaml {
    parse(src).unwrap().as_hash().unwrap().values().next().unwrap().clone()
}

/// yaml.v2 keeps the source text of a scalar unmarshaled into a string.
#[test]
fn strings_keep_the_source_text() {
    let f = |src: &str, want: &str| assert_eq!(string(&field(src), "f").unwrap(), want, "{src:?}");
    f("bearer_token: 0123", "0123");
    f("bearer_token: 0x1F", "0x1F");
    f("bearer_token: +5", "+5");
    f("bearer_token: 0o17", "0o17");
    f("bearer_token: True", "True");
    f("password: 007", "007");
    f("server_name: 012", "012");
    f("a: 1_000", "1_000");
    f("a: 1.50", "1.50");
    f("a: yes", "yes");
    f("a: 'null'", "null");
    f("a: ~", "");
    f("a: null", "");
    f("a: NULL", "");
    f("a:", "");
    f("a: !!str 007", "007");
    f("x: &v 007\na: *v", "007");
}

#[test]
fn keys_and_lists_keep_the_source_text() {
    let v = parse("007: [0x1F, True]").unwrap();
    let entries = mapping(&v, "t").unwrap();
    assert_eq!(entries[0].0, "007");
    assert_eq!(string_list(entries[0].1, "f").unwrap(), ["0x1F", "True"]);
}

#[test]
fn booleans_follow_yaml_v2() {
    let f = |src: &str, want: Option<bool>| assert_eq!(boolean(&field(src), "f").ok(), want, "{src:?}");
    for t in ["y", "Y", "yes", "Yes", "YES", "true", "True", "TRUE", "on", "On", "ON"] {
        f(&format!("a: {t}"), Some(true));
    }
    for t in ["n", "N", "no", "No", "NO", "false", "False", "FALSE", "off", "Off", "OFF"] {
        f(&format!("a: {t}"), Some(false));
    }
    f("a: ~", Some(false));
    f("a: 'true'", None);
    f("a: \"yes\"", None);
    f("a: 1", None);
    f("a: yEs", None);
}

#[test]
fn rejects_duplicate_keys_and_syntax_errors() {
    assert!(parse("a: 1\na: 2").is_err());
    assert!(parse("a: [").is_err());
    assert!(matches!(parse("").unwrap(), Yaml::Null));
}
