use super::*;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TestParams {
    src_addr: &'static str,
    dst_extra_labels: Vec<&'static str>,
}

fn unit(tenant: &str, metric_name: &str, min_timestamp: i64, max_timestamp: i64) -> Unit {
    Unit { tenant: tenant.to_owned(), metric_name: metric_name.to_owned(), min_timestamp, max_timestamp }
}

#[test]
fn state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.state").to_str().unwrap().to_owned();
    let params = TestParams { src_addr: "http://src", dst_extra_labels: vec!["b=2", "a=1"] };

    // Load creates the missing state file.
    let st = State::load(&path, &params).unwrap();
    assert_eq!(st.done_count(), 0);
    let u1 = unit("", "foo bar", 1, 2);
    let u2 = unit("1:0", "foo", 1, 2);
    let u3 = unit("", "baz", 3, 4);
    st.mark_done(&u1).unwrap();
    st.mark_done(&u2).unwrap();
    drop(st);

    // The first line is params in JSON.
    let want = format!("{{\"srcAddr\":\"http://src\",\"dstExtraLabels\":[\"b=2\",\"a=1\"]}}\n{u1}\n{u2}\n");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), want);

    // Simulate a partially written line for "foo". It must be ignored, since it isn't newline-terminated.
    let u4 = unit("", "foo", 3, 4);
    let mut f = OpenOptions::new().append(true).open(&path).unwrap();
    f.write_all(u4.to_string().as_bytes()).unwrap();
    drop(f);

    let st = State::load(&path, &params).unwrap();
    assert!(st.is_done(&u1) && st.is_done(&u2) && !st.is_done(&u3) && !st.is_done(&u4), "{:?}", st.done);

    // The incomplete last line is removed by Load, so the appended line isn't glued to it.
    st.mark_done(&u3).unwrap();
    drop(st);
    let st = State::load(&path, &params).unwrap();
    assert!(st.is_done(&u1) && st.is_done(&u2) && st.is_done(&u3) && !st.is_done(&u4), "{:?}", st.done);
    assert_eq!(st.done_count(), 3);
    drop(st);

    // The state file with different params is rejected.
    let other = TestParams { src_addr: "http://another-src", ..params.clone() };
    State::load(&path, &other).unwrap_err();

    // The state file without complete header is rejected.
    std::fs::write(&path, "{\"srcAddr\":").unwrap();
    State::load(&path, &params).unwrap_err();
}

#[test]
fn json_is_escaped_like_in_go() {
    assert_eq!(go_json(&"{a!=\"<&>\"}\u{2028}é").unwrap(), r#""{a!=\"\u003c\u0026\u003e\"}\u2028é""#);
}

#[test]
fn invalid_lines_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s").to_str().unwrap().to_owned();
    std::fs::write(&path, b"1\n- 1 2 a b\n\n- x 2 a\n- 1 2 \n 1 2 a\n\xff\n").unwrap();
    let st = State::load(&path, &1).unwrap();
    assert_eq!(st.done, HashSet::from(["- 1 2 a b".to_owned()]));
}
