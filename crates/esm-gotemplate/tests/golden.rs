//! Compares the results with those of Go's `text/template`.
use std::collections::BTreeMap;
use std::sync::Arc;

use esm_gotemplate::time::{Duration, Time};
use esm_gotemplate::{StructValue, Template, Value};

fn strings(items: &[(&str, &str)]) -> Value {
    Value::StrMap(Arc::new(items.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()))
}

fn structure(type_name: &'static str, embeds_first: bool, fields: Vec<(&'static str, Value)>) -> Value {
    Value::Struct(Arc::new(StructValue { type_name, fields, embeds_first }))
}

fn data() -> Value {
    let any = [
        ("n", Value::Int(5)),
        ("nil", Value::Nil),
        ("m", strings(&[("x", "y")])),
        ("s", "str".into()),
        ("f", Value::Float(2.5)),
    ];
    let item =
        |label, value| structure("main.item", false, vec![("Labels", strings(&[("foo", label)])), ("Value", value)]);
    let list = |items: Vec<Value>| Value::List { elem: "main.item", items: items.into() };
    let inner = vec![("Type", "vlogs".into()), ("For", Value::Duration(Duration::from_secs(90)))];
    let fields = vec![
        ("Inner", structure("main.Inner", false, inner)),
        ("Labels", strings(&[("job", "a<b>&\"'"), ("instance", "host:1"), ("é", "ü")])),
        ("Any", Value::AnyMap(Arc::new(any.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()))),
        ("Value", Value::Float(1_234_567.891)),
        ("N", Value::Int(7)),
        ("U", Value::Uint64(3)),
        ("T", Value::Time(Time::utc_date(2022, 8, 19, 20, 34, 58, 651_387_237))),
        ("Items", list(vec![item("bar", Value::Float(1.0)), item("baz", Value::Float(2.5))])),
        ("Empty", list(Vec::new())),
        ("HTML", Value::Html("<b>".into())),
        ("Inf", Value::Float(f64::INFINITY)),
    ];
    structure("main.data", true, fields)
}

/// Compares the trees, the outputs and the errors with those of Go for the templates in `path`.
fn check(path: &str) {
    let text = std::fs::read_to_string(path).unwrap();
    let data = data();
    let mut failures = Vec::new();
    for line in text.lines() {
        let want: BTreeMap<String, String> = serde_json::from_str(line).unwrap();
        let template = want["template"].clone();
        let mut t = Template::new("");
        let mut got = BTreeMap::from([("template".to_owned(), template.clone())]);
        let result = t.parse(&template).and_then(|()| {
            let tree = t.templates().into_iter().find(|(name, _)| name.is_empty()).map(|(_, tree)| tree);
            got.insert("tree".to_owned(), tree.unwrap_or_default());
            t.execute(data.clone())
        });
        match result {
            Ok(out) => got.insert("out".to_owned(), out),
            Err(e) => got.insert("err".to_owned(), e),
        };
        if got != want {
            let diff = |m: &BTreeMap<String, String>| format!("{:?} {:?}", m.get("out"), m.get("err"));
            failures.push(format!("{template:?}\n  got:  {}\n  want: {}", diff(&got), diff(&want)));
        }
    }
    let shown: Vec<_> = failures.iter().take(40).cloned().collect();
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), shown.join("\n"));
}

#[test]
fn templates_work_like_in_go() {
    check(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/templates.jsonl"));
}

/// For comparing with many generated templates.
#[test]
fn templates_of_the_environment_work_like_in_go() {
    if let Ok(path) = std::env::var("GO_TEMPLATES") {
        check(&path);
    }
}
