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

/// Merge keys, as `yaml.UnmarshalStrict` of yaml.v2 applies them.
#[test]
fn merge_keys() {
    use crate::promauth::HttpClientConfig;

    let load = |text: &str| -> Result<HttpClientConfig, String> {
        let root = parse(text).unwrap();
        let mut configs = Vec::new();
        for (name, value) in mapping(&root, "map").map_err(|e| e.to_string())? {
            if name == "c" {
                configs.push(HttpClientConfig::from_yaml(value).map_err(|e| e.to_string())?);
            }
        }
        Ok(configs.remove(0))
    };
    let base = "a: &a {bearer_token: t, tls_config: {ca_file: ca}, oauth2: {endpoint_params: {p: '1'}}}\n";
    let c = load(&format!("{base}c: {{<<: *a, bearer_token: u, tls_config: {{server_name: s}}}}")).unwrap();
    assert_eq!(c.bearer_token.unwrap().0, "u");
    // Nested structs are filled in place.
    let tls = c.tls_config.unwrap();
    assert_eq!((tls.ca_file.as_str(), tls.server_name.as_str()), ("ca", "s"));
    let c = load(&format!("{base}c: {{bearer_token: u, <<: [*a]}}")).unwrap();
    assert_eq!(c.bearer_token.unwrap().0, "t");
    let err = load(&format!("{base}c: {{<<: *a, oauth2: {{endpoint_params: {{p: '2'}}}}}}")).unwrap_err();
    assert!(err.contains("key \"p\" already set in map"), "{err}");
    let err = load("c: {<<: foo}").unwrap_err();
    assert!(err.contains("map merge requires map or sequence of maps as the value"), "{err}");
}

/// A missing space after the colon of a flow mapping makes the value a part of the key.
#[test]
fn unknown_fields_do_not_echo_values() {
    let v = parse("{password:s3cret}").unwrap();
    let err = format!("{:#}", fill(&v, "promauth.BasicAuthConfig", |_, _| Ok(false)).unwrap_err());
    assert_eq!(err, "yaml: field password:xxxxx not found in type promauth.BasicAuthConfig");
}

#[test]
fn equal_keys_are_refused_only_by_the_strict_parser() {
    let text = "a: 1\na: 2\n---\n{<<: {b: 1}, b: 2}";
    assert!(parse(text).is_err());
    let documents = parse_documents(text).unwrap();
    let values =
        |v: &Yaml| lenient_mapping(v, "map").unwrap().into_iter().map(|(k, v)| (k, v.clone())).collect::<Vec<_>>();
    assert_eq!(values(&documents[0]), [("a".to_owned(), Yaml::Real("2".to_owned()))]);
    assert_eq!(values(&documents[1]), [("b".to_owned(), Yaml::Real("2".to_owned()))]);
    assert!(mapping(&documents[1], "map").is_err());
}
