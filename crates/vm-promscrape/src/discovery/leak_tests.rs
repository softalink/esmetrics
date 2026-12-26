//! API response bodies, and parser messages which quote them, stay out of errors and logs.
use std::path::Path;

use serde::Deserialize;

use super::common::from_json;

const MARKER: &str = "S3CRET_BODY";

fn assert_hidden(err: impl std::fmt::Display) {
    let err = err.to_string();
    assert!(!err.contains(MARKER), "the body is echoed: {err}");
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Typed {
    n: i64,
    list: Vec<String>,
}

#[test]
fn json_errors_do_not_quote_the_body() {
    for body in [
        format!(r#""{MARKER}""#),
        format!(r#"{{"n":"{MARKER}"}}"#),
        format!(r#"{{"list":"{MARKER}"}}"#),
        format!(r#"{{"{MARKER}"#),
        MARKER.to_owned(),
    ] {
        let e = from_json::<Typed>(body.as_bytes()).map(|t| (t.n, t.list)).unwrap_err();
        assert_hidden(&e);
        assert_hidden(format!("{e:?}"));
    }
}

/// Every place which formats a response into a text is found by this scan.
#[test]
fn no_source_formats_a_response_body() {
    fn scan(dir: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                scan(&path, found);
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if name.contains("test") {
                continue;
            }
            for (i, line) in std::fs::read_to_string(&path).unwrap().lines().enumerate() {
                let lossy = ["from_utf8_lossy(data)", "from_utf8_lossy(&data)", "from_utf8_lossy(&resp"]
                    .iter()
                    .any(|p| line.contains(p));
                // Conversions of a body into a value are fine.
                if lossy && !line.contains("into_owned") && !line.contains("attributes_to_children") {
                    found.push(format!("{}:{}", path.display(), i + 1));
                }
            }
        }
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = Vec::new();
    scan(&src.join("discovery"), &mut found);
    scan(&src.join("discoveryutil"), &mut found);
    assert!(found.is_empty(), "{found:#?}");
}
