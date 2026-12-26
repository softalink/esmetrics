use regex::{NoExpand, Regex};

use super::Tracer;

fn zero_durations_in_trace(s: &str) -> String {
    Regex::new(r" [0-9.]+ms: ").unwrap().replace_all(s, NoExpand(" 0ms: ")).into_owned()
}

fn zero_json_durations_in_trace(s: &str) -> String {
    let re = Regex::new(r#""duration_msec":[0-9.]+"#).unwrap();
    re.replace_all(s, NoExpand(r#""duration_msec":0"#)).into_owned()
}

fn assert_traces(got: &str, want: &str) {
    assert_eq!(zero_durations_in_trace(got), zero_durations_in_trace(want));
}

fn assert_json_traces(got: &str, want: &str) {
    assert_eq!(zero_json_durations_in_trace(got), zero_json_durations_in_trace(want));
}

#[test]
fn tracer_disabled() {
    let qt = Tracer::new(false, format_args!("test"));
    assert!(!qt.enabled());
    let child = qt.new_child(format_args!("child done {}", 456));
    assert!(!child.enabled());
    child.printf(format_args!("foo {}", 123));
    child.done();
    qt.printf(format_args!("parent {}", 789));
    qt.add_json(b"foobar").unwrap();
    qt.done();
    assert_eq!(qt.to_string(), "");
    assert_eq!(qt.to_json(), "");
}

#[test]
fn tracer_enabled() {
    let qt = Tracer::new(true, format_args!("test"));
    assert!(qt.enabled());
    let child = qt.new_child(format_args!("child done {}", 456));
    assert!(child.enabled());
    child.printf(format_args!("foo {}", 123));
    child.done();
    qt.printf(format_args!("parent {}", 789));
    qt.donef(format_args!("foo {}", 33));
    let want = "- 0ms: : test: foo 33\n| - 0ms: child done 456\n| | - 0ms: foo 123\n| - 0ms: parent 789\n";
    assert_traces(&qt.to_string(), want);
}

#[test]
fn tracer_multiline() {
    let qt = Tracer::new(true, format_args!("line1\nline2"));
    qt.printf(format_args!("line3\nline4\n"));
    qt.done();
    let want = "- 0ms: : line1\n| line2\n| - 0ms: line3\n| | line4\n";
    assert_traces(&qt.to_string(), want);
}

#[test]
fn tracer_to_json() {
    let qt = Tracer::new(true, format_args!("test"));
    assert!(qt.enabled());
    let child = qt.new_child(format_args!("child done {}", 456));
    assert!(child.enabled());
    child.printf(format_args!("foo {}", 123));
    child.done();
    qt.printf(format_args!("parent {}", 789));
    qt.done();
    let want = concat!(
        r#"{"duration_msec":0,"message":": test","children":["#,
        r#"{"duration_msec":0,"message":"child done 456","children":["#,
        r#"{"duration_msec":0,"message":"foo 123"}]},"#,
        r#"{"duration_msec":0,"message":"parent 789"}]}"#
    );
    assert_json_traces(&qt.to_json(), want);
}

#[test]
fn trace_add_json() {
    let child = Tracer::new(true, format_args!("child"));
    child.printf(format_args!("foo"));
    child.done();
    let json_trace = child.to_json();
    let qt = Tracer::new(true, format_args!("parent"));
    qt.printf(format_args!("first_line"));
    qt.add_json(json_trace.as_bytes()).unwrap();
    qt.printf(format_args!("last_line"));
    qt.add_json(b"").unwrap();
    qt.done();
    let want = "- 0ms: : parent\n| - 0ms: first_line\n| - 0ms: : child\n| | - 0ms: foo\n| - 0ms: last_line\n";
    assert_traces(&qt.to_string(), want);

    let want = concat!(
        r#"{"duration_msec":0,"message":": parent","children":["#,
        r#"{"duration_msec":0,"message":"first_line"},"#,
        r#"{"duration_msec":0,"message":": child","children":["#,
        r#"{"duration_msec":0,"message":"foo"}]},"#,
        r#"{"duration_msec":0,"message":"last_line"}]}"#
    );
    assert_json_traces(&qt.to_json(), want);
}

#[test]
fn trace_missing_donef() {
    let qt = Tracer::new(true, format_args!("parent"));
    qt.printf(format_args!("parent printf"));
    let child = qt.new_child(format_args!("child"));
    child.printf(format_args!("child printf"));
    qt.printf(format_args!("another parent printf"));
    let want = "- 0.000ms: missing Tracer.Done() call for the trace with message=: parent\n";
    assert_traces(&qt.to_string(), want);
}

#[test]
fn trace_concurrent() {
    let qt = Tracer::new(true, format_args!("parent"));
    let local = qt.new_child(format_args!("local"));
    local.printf(format_args!("abc"));
    local.done();
    let threads: Vec<_> = (0..3)
        .map(|i| {
            let child = qt.new_child(format_args!("child {i}"));
            std::thread::spawn(move || (0..100).for_each(|j| child.printf(format_args!("message {j}"))))
        })
        .collect();
    qt.done();
    // It is safe to print the trace while the children aren't done yet.
    let s = qt.to_string();
    threads.into_iter().for_each(|t| t.join().unwrap());
    let want = "- 0.008ms: : parent\n\
                | - 0.002ms: local\n\
                | | - 0.000ms: abc\n\
                | - 0.000ms: missing Tracer.Done() call for the trace with message=child 0\n\
                | - 0.000ms: missing Tracer.Done() call for the trace with message=child 1\n\
                | - 0.000ms: missing Tracer.Done() call for the trace with message=child 2\n";
    assert_traces(&s, want);
}

#[test]
fn zero_duration_in_trace() {
    let s = "- 123ms: missing Tracer.Donef() call\n| - 0ms: parent printf\n| - 54ms: missing Tracer.Donef() call\n\
             | | - 45ms: child printf\n| - 0ms: another parent printf\n";
    let want = "- 0ms: missing Tracer.Donef() call\n| - 0ms: parent printf\n| - 0ms: missing Tracer.Donef() call\n\
                | | - 0ms: child printf\n| - 0ms: another parent printf\n";
    assert_eq!(zero_durations_in_trace(s), want);
}

#[test]
fn zero_json_duration_in_trace() {
    let s = concat!(
        r#"{"duration_msec":123,"message":"parent","children":["#,
        r#"{"duration_msec":0,"message":"first_line"},"#,
        r#"{"duration_msec":434,"message":"child","children":["#,
        r#"{"duration_msec":343,"message":"foo"}]},"#,
        r#"{"duration_msec":0,"message":"last_line"}]}"#
    );
    let want = concat!(
        r#"{"duration_msec":0,"message":"parent","children":["#,
        r#"{"duration_msec":0,"message":"first_line"},"#,
        r#"{"duration_msec":0,"message":"child","children":["#,
        r#"{"duration_msec":0,"message":"foo"}]},"#,
        r#"{"duration_msec":0,"message":"last_line"}]}"#
    );
    assert_eq!(zero_json_durations_in_trace(s), want);
}
