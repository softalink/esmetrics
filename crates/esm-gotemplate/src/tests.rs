use super::*;

#[test]
fn nesting_is_limited() {
    // On a thread with the default stack.
    let run = || {
        let mut t = Template::new("");
        t.parse(r#"{{define "a"}}{{if true}}{{template "a" .}}{{end}}{{end}}{{template "a" 1}}"#).unwrap();
        assert!(t.execute(Value::Nil).unwrap_err().contains("exceeded maximum template depth"));
        let n = 100_000;
        for s in [
            format!("{{{{{}1{}}}}}", "(".repeat(n), ")".repeat(n)),
            format!("{}{}", "{{if 1}}".repeat(n), "{{end}}".repeat(n)),
            format!("{{{{if 1}}}}{}{{{{end}}}}", "{{else if 1}}".repeat(n)),
        ] {
            assert!(t.parse(&s).unwrap_err().contains("max expression depth exceeded"));
        }
    };
    std::thread::spawn(run).join().unwrap();
}
