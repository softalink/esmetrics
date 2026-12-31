use std::sync::Arc;

use parking_lot::Mutex;

use super::*;
use crate::discovery::SdConfig as _;
use crate::discovery::testutil::{Server, labels, status};
use crate::discoveryutil::test_equal_labelss;

#[test]
fn add_http_target_labels() {
    let src = [HttpGroupTarget {
        targets: vec!["127.0.0.1:9100".into(), "127.0.0.2:91001".into()],
        labels: BTreeMap::from([
            ("__meta_kubernetes_pod".to_owned(), "pod-1".to_owned()),
            ("__meta_consul_dc".to_owned(), "dc-2".to_owned()),
        ]),
    }];
    let got = super::add_http_target_labels(&src, "http://foo.bar/baz?aaa=bb");
    let want = |address| {
        labels(&[
            ("__address__", address),
            ("__meta_kubernetes_pod", "pod-1"),
            ("__meta_consul_dc", "dc-2"),
            ("__meta_url", "http://foo.bar/baz?aaa=bb"),
        ])
    };
    test_equal_labelss(&got, &[want("127.0.0.1:9100"), want("127.0.0.2:91001")]);
}

#[test]
fn parse_api_response() {
    let data = r#"[
		{"targets": ["http://target-1:9100","http://target-2:9150"],
		"labels": {"label-1":"value-1"} }
		]"#;
    let result = super::parse_api_response(data.as_bytes(), "/ok").unwrap();
    let want = [HttpGroupTarget {
        labels: BTreeMap::from([("label-1".to_owned(), "value-1".to_owned())]),
        targets: vec!["http://target-1:9100".into(), "http://target-2:9150".into()],
    }];
    assert_eq!(result, want);
}

#[test]
fn sd_config_get_labels() {
    let current = Arc::new(Mutex::new((200, r#"[{"targets":["10.0.0.2:9100"],"labels":{"job":"node"}}]"#)));
    let c = Arc::clone(&current);
    let srv = Server::new(move |_| {
        let (code, body) = *c.lock();
        status(code, body)
    });
    let sdc = SdConfig { url: srv.url.clone(), ..SdConfig::default() };
    let noop: crate::discovery::ScrapeWorkFunc = Arc::new(|_| None);
    sdc.must_start(".", &noop);
    let cfg = match &*sdc.state.0.lock() {
        Some(Ok(r)) => Arc::clone(&r.cfg),
        _ => panic!("not started"),
    };
    let assert_labels = |want: &[Labels<'static>]| {
        let got = sdc.get_labels(".").expect("unexpected get_labels error");
        test_equal_labelss(&got, want);
    };
    let target = |address: &str, job: &str| labels(&[("__address__", address), ("job", job), ("__meta_url", &srv.url)]);
    assert_labels(&[target("10.0.0.2:9100", "node")]);
    let update = |code: u16, body: &'static str| {
        *current.lock() = (code, body);
        cfg.refresh_targets_if_needed();
    };
    update(200, "[]");
    assert_labels(&[]);
    let two = r#"[{"targets":["10.0.0.1:9100"],"labels":{"job":"node"}},{"targets":["10.0.0.5:8429"],"labels":{"job":"vmagent"}}]"#;
    let want = [target("10.0.0.1:9100", "node"), target("10.0.0.5:8429", "vmagent")];
    update(200, two);
    assert_labels(&want);
    update(503, "Internal Server Error");
    assert!(sdc.get_labels(".").is_err(), "unexpected empty error");
    update(200, two);
    assert_labels(&want);
    let before = Arc::clone(&cfg.target_labels.lock());
    update(200, two);
    assert!(Arc::ptr_eq(&before, &cfg.target_labels.lock()), "expected identical response to be deduplicated");
    sdc.must_stop();
}

#[test]
fn secrets_stay_out_of_errors_and_yaml() {
    let srv = Server::new(|_| status(500, "boom"));
    let v = esm_http::promauth::yaml::parse(&format!(
        "url: 'http://user:SEKRET1@{}/sd?token=SEKRET2'\nbasic_auth:\n  username: u\n  password: SEKRET3\n",
        srv.host()
    ))
    .unwrap();
    let sdc = SdConfig::from_yaml(&v).unwrap();
    let noop: crate::discovery::ScrapeWorkFunc = Arc::new(|_| None);
    sdc.must_start(".", &noop);
    let err = format!("{:#}", sdc.get_labels(".").unwrap_err());
    let yaml = crate::yamlconv::emit(&sdc.to_yaml());
    sdc.must_stop();
    for s in [err, yaml] {
        assert!(!s.contains("SEKRET"), "{s}");
    }
}
