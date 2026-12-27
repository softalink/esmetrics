use vm_http::client::Request;
use vm_http::url::Values;

use super::utils::request_to_curl;
use super::web::params_to_strings;
use super::*;

fn entry(at: Time) -> StateEntry {
    StateEntry { at, ..StateEntry::default() }
}

#[test]
fn rule_state() {
    const SIZE: usize = 20;
    let state = RuleState::new(SIZE as i64);
    assert!(state.last().at.is_zero());

    let now = Time::now();
    state.add(entry(now));
    assert_eq!(state.last().at, now);

    std::thread::sleep(std::time::Duration::from_millis(1));
    let now2 = Time::now();
    state.add(entry(now2));
    assert_eq!(state.last().at, now2);
    let all: Vec<Time> = state.all().iter().map(|e| e.at).collect();
    assert_eq!(all, [now2, now]);

    let mut last = Time::default();
    for _ in 0..SIZE * 2 {
        last = Time::now();
        state.add(entry(last));
    }
    assert_eq!(state.last().at, last);
    assert_eq!(state.all().len(), SIZE);
}

/// Tests the concurrent execution of state updates.
#[test]
fn rule_state_concurrent() {
    let state = RuleState::new(20);
    std::thread::scope(|s| {
        for _ in 0..50 {
            s.spawn(|| {
                for _ in 0..100 {
                    state.add(entry(Time::now()));
                    state.all();
                    state.last();
                }
            });
        }
    });
}

#[test]
fn request_to_curl_test() {
    let f = |url: &str, params: &[(&str, &str)], headers: &[(&str, &str)], want: &str| {
        let mut req = Request::new("POST", url).unwrap();
        let mut query = Values::default();
        params.iter().for_each(|(k, v)| query.add(k, v));
        req.url.raw_query = query.encode();
        headers.iter().for_each(|(k, v)| req.headers.set(k, v));
        assert_eq!(request_to_curl(&req), want);
    };
    let query = [("query", "up"), ("step", "10")];

    f("foo.com", &[], &[], "curl -X POST 'http://foo.com'");
    f("foo.com", &[], &[("foo", "bar"), ("baz", "qux")], "curl -X POST -H 'Baz: qux' -H 'Foo: bar' 'http://foo.com'");
    f("foo.com", &query, &[], "curl -X POST 'http://foo.com?query=up&step=10'");
    f("http://foo.com", &query, &[], "curl -X POST 'http://foo.com?query=up&step=10'");
    f("https://foo.com", &query, &[], "curl -k -X POST 'https://foo.com?query=up&step=10'");
    f("https://user:pass@foo.com", &query, &[], "curl -k -X POST 'https://user:xxxxx@foo.com?query=up&step=10'");
    let auth = "curl -k -X POST -H 'Authorization: <secret>' 'https://user:xxxxx@foo.com'";
    f("https://user:pass@foo.com", &[], &[("Authorization", "Bearer 123456")], auth);
    f("https://user:pass@foo.com", &[], &[("Authorization", "Basic 123456")], auth);
    for (name, value, shown) in [
        ("My-Password", "mypassword", "My-Password"),
        ("key-for", "my-new-key", "Key-For"),
        ("My-Secret-Org", "secret-organization", "My-Secret-Org"),
        ("Token", "secret-token", "Token"),
    ] {
        let want = format!("curl -k -X POST -H '{shown}: <secret>' 'https://foo.com'");
        f("https://foo.com", &[], &[(name, value)], &want);
    }
}

#[test]
fn recording_to_api() {
    let _lock = lock_globals();
    let fq = FakeQuerier::default();
    fq.add([metric(&[1.0], &[0], &[])]);
    let cfg = config::Group {
        name: "group".to_owned(),
        file: "rules.yaml".to_owned(),
        concurrency: 1,
        rules: vec![config::Rule {
            id: 1248,
            record: "record_name".to_owned(),
            expr: "up".to_owned(),
            labels: strings(&[("label", "value")]),
            update_entries_limit: Some(44),
            ..config::Rule::default()
        }],
        ..config::Group::default()
    };
    let g = Group::new(&cfg, &fq, Duration::MINUTE, &BTreeMap::new());
    let want = ApiRule {
        name: "record_name".to_owned(),
        query: "up".to_owned(),
        labels: strings(&[("label", "value")]),
        health: "ok",
        kind: TYPE_RECORDING,
        datasource_type: "prometheus".to_owned(),
        id: "1248".to_owned(),
        group_id: g.id().to_string(),
        group_name: "group".to_owned(),
        file: "rules.yaml".to_owned(),
        max_updates: 44,
        ..ApiRule::default()
    };
    assert_eq!(g.rules()[0].to_api(), want);
}

#[test]
fn url_values_to_strings() {
    let mut params = Values::default();
    params.add("param2", "anotherparam");
    params.add("param1", "param1");
    assert_eq!(params_to_strings(&params), ["param1=param1", "param2=anotherparam"]);

    // Not in Go: the credentials are hidden, also in URLs.
    let mut params = Values::default();
    params.add("target", "http://user:s3cret@h/?token=s3cret");
    params.add("token", "s3cret");
    assert_eq!(params_to_strings(&params), ["target=http://xxxxx@h/?token=<secret>", "token=<secret>"]);
}

/// Go shows them.
#[test]
fn api_hides_credentials() {
    let _lock = lock_globals();
    let header = |key: &str, value: &str| config::Header { key: key.to_owned(), value: value.to_owned() };
    let mut params = Values::default();
    params.add("authKey", "SEKRET");
    params.add("nocache", "1");
    let cfg = config::Group {
        params,
        headers: vec![header("Authorization", "Bearer SEKRET"), header("TenantID", "foo")],
        notifier_headers: vec![header("X-Token", "SEKRET")],
        ..config::Group::default()
    };
    let json = Group::new(&cfg, &FakeQuerier::default(), Duration::MINUTE, &BTreeMap::new()).to_api().to_json();
    assert!(!json.contains("SEKRET"), "{json}");
    assert!(json.contains(r#""params":["authKey=\u003csecret\u003e","nocache=1"]"#), "{json}");
    assert!(json.contains(r#""headers":["Authorization: \u003csecret\u003e","TenantID: foo"]"#), "{json}");
}
