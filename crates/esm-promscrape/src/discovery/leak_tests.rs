//! API response bodies, and parser messages which quote them, stay out of errors and logs.
use std::path::Path;

use esm_runtime::logger;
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
    fn scan(dir: &Path, patterns: &[&str], found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                scan(&path, patterns, found);
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if name.contains("test") || !name.ends_with(".rs") {
                continue;
            }
            for (i, line) in std::fs::read_to_string(&path).unwrap().lines().enumerate() {
                let lossy = patterns.iter().any(|p| line.contains(p));
                // Conversions of a body into a value are fine.
                if lossy && !line.contains("into_owned") && !line.contains("attributes_to_children") {
                    found.push(format!("{}:{}", path.display(), i + 1));
                }
            }
        }
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let responses = ["from_utf8_lossy(&body)", "from_utf8_lossy(&resp.body"];
    // The names which only mean a response in the code of discovery.
    let mut discovery = responses.to_vec();
    discovery.extend(["from_utf8_lossy(data)", "from_utf8_lossy(&data)", "from_utf8_lossy(&resp"]);
    let mut found = Vec::new();
    scan(&src.join("discovery"), &discovery, &mut found);
    scan(&src.join("discoveryutil"), &discovery, &mut found);
    scan(&src, &responses, &mut found);
    scan(&src.join("../../esm-http/src"), &responses, &mut found);
    assert!(found.is_empty(), "{found:#?}");
}

#[derive(Clone, Default)]
struct Output(std::sync::Arc<parking_lot::Mutex<Vec<u8>>>);

impl std::io::Write for Output {
    fn write(&mut self, p: &[u8]) -> std::io::Result<usize> {
        self.0.lock().extend_from_slice(p);
        Ok(p.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The addresses of Docker Swarm are only logged when they cannot be parsed.
#[test]
fn swarm_address_logs_do_not_quote_the_response() {
    let output = Output::default();
    logger::set_output_for_tests(Box::new(output.clone()));
    super::dockerswarm::log_bad_addresses_for_tests("S3CRET_ADDRESS");
    logger::reset_output_for_tests();
    let log = String::from_utf8(output.0.lock().clone()).unwrap();
    assert!(log.contains("14 bytes") && !log.contains("S3CRET_ADDRESS"), "{log}");
}

/// The end of serde's type errors says what was expected, which is a text of the program.
#[test]
fn json_type_errors_say_what_was_expected() {
    for body in [format!(r#"{{"n":"{MARKER}"}}"#), format!(r#"{{"n":"x, expected {MARKER}"}}"#)] {
        let err = from_json::<Typed>(body.as_bytes()).map(|t| (t.n, t.list)).unwrap_err().to_string();
        assert_eq!(err, "invalid type, expected i64 in the JSON document");
    }
}

#[test]
fn error_codes_are_kept_when_they_are_plain() {
    use super::common::error_code;
    let code = |body: &str| error_code(body.as_bytes());
    assert_eq!(code(r#"{"error":{"code":401,"message":"S3CRET"}}"#), ", error code: 401");
    assert_eq!(code(r#"{"itemNotFound":{"code":"Not.Found_1","message":"S3CRET"}}"#), ", error code: Not.Found_1");
    for body in [r#"{"error":{"code":"a b"}}"#, r#"{"error":{"code":"x\ny"}}"#, r#"{"code":{}}"#, "S3CRET"] {
        assert_eq!(code(body), "", "{body}");
    }
}
