#![allow(clippy::needless_update)] // Struct literals converted from Go.
// Generated from api_watcher_test.go; the helpers are hand-written.
use super::{SdConfig, Selector};
use crate::discovery::SdConfig as _;
use crate::discovery::kubernetes::testutil::{api_server, swc_func};
use crate::discovery::testutil::{Server, wait_for};

#[test]
fn get_api_paths_with_namespaces() {
    let f = |role: &str, namespaces: &[String], selectors: &[Selector], want: &[String]| {
        assert_eq!(super::watcher::get_api_paths_with_namespaces(role, namespaces, selectors), want, "role={role}");
    };
    f("node", &[], &[], &["/api/v1/nodes".into()]);
    f("node", &["foo".into(), "bar".into()], &[], &["/api/v1/nodes".into()]);
    f(
        "node",
        &[],
        &[Selector { role: "pod".into(), label: "foo".into(), field: "bar".into(), ..Default::default() }],
        &["/api/v1/nodes".into()],
    );
    f(
        "node",
        &[],
        &[Selector { role: "node".into(), label: "foo".into(), field: "bar".into(), ..Default::default() }],
        &["/api/v1/nodes?labelSelector=foo&fieldSelector=bar".into()],
    );
    f(
        "node",
        &["x".into(), "y".into()],
        &[Selector { role: "node".into(), label: "foo".into(), field: "bar".into(), ..Default::default() }],
        &["/api/v1/nodes?labelSelector=foo&fieldSelector=bar".into()],
    );
    f("pod", &[], &[], &["/api/v1/pods".into()]);
    f(
        "pod",
        &["foo".into(), "bar".into()],
        &[],
        &["/api/v1/namespaces/foo/pods".into(), "/api/v1/namespaces/bar/pods".into()],
    );
    f(
        "pod",
        &[],
        &[Selector { role: "node".into(), label: "foo".into(), ..Default::default() }],
        &["/api/v1/pods".into()],
    );
    f(
        "pod",
        &[],
        &[
            Selector { role: "pod".into(), label: "foo".into(), ..Default::default() },
            Selector { role: "pod".into(), label: "x".into(), field: "y".into(), ..Default::default() },
        ],
        &["/api/v1/pods?labelSelector=foo%2Cx&fieldSelector=y".into()],
    );
    f(
        "pod",
        &["x".into(), "y".into()],
        &[
            Selector { role: "pod".into(), label: "foo".into(), ..Default::default() },
            Selector { role: "pod".into(), label: "x".into(), field: "y".into(), ..Default::default() },
        ],
        &[
            "/api/v1/namespaces/x/pods?labelSelector=foo%2Cx&fieldSelector=y".into(),
            "/api/v1/namespaces/y/pods?labelSelector=foo%2Cx&fieldSelector=y".into(),
        ],
    );
    f("service", &[], &[], &["/api/v1/services".into()]);
    f(
        "service",
        &["x".into(), "y".into()],
        &[],
        &["/api/v1/namespaces/x/services".into(), "/api/v1/namespaces/y/services".into()],
    );
    f(
        "service",
        &[],
        &[
            Selector { role: "node".into(), label: "foo".into(), ..Default::default() },
            Selector { role: "service".into(), field: "bar".into(), ..Default::default() },
        ],
        &["/api/v1/services?fieldSelector=bar".into()],
    );
    f(
        "service",
        &["x".into(), "y".into()],
        &[Selector { role: "service".into(), label: "abc=de".into(), ..Default::default() }],
        &[
            "/api/v1/namespaces/x/services?labelSelector=abc%3Dde".into(),
            "/api/v1/namespaces/y/services?labelSelector=abc%3Dde".into(),
        ],
    );
    f("endpoints", &[], &[], &["/api/v1/endpoints".into()]);
    f(
        "endpoints",
        &["x".into(), "y".into()],
        &[],
        &["/api/v1/namespaces/x/endpoints".into(), "/api/v1/namespaces/y/endpoints".into()],
    );
    f(
        "endpoints",
        &["x".into(), "y".into()],
        &[
            Selector { role: "endpoints".into(), label: "bbb".into(), ..Default::default() },
            Selector { role: "node".into(), label: "aa".into(), ..Default::default() },
        ],
        &[
            "/api/v1/namespaces/x/endpoints?labelSelector=bbb".into(),
            "/api/v1/namespaces/y/endpoints?labelSelector=bbb".into(),
        ],
    );
    f("endpointslice", &[], &[], &["/apis/discovery.k8s.io/v1/endpointslices".into()]);
    f(
        "endpointslice",
        &["x".into(), "y".into()],
        &[Selector {
            role: "endpointslice".into(),
            field: "field".into(),
            label: "label".into(),
            ..Default::default()
        }],
        &[
            "/apis/discovery.k8s.io/v1/namespaces/x/endpointslices?labelSelector=label&fieldSelector=field".into(),
            "/apis/discovery.k8s.io/v1/namespaces/y/endpointslices?labelSelector=label&fieldSelector=field".into(),
        ],
    );
    f("ingress", &[], &[], &["/apis/networking.k8s.io/v1/ingresses".into()]);
    f(
        "ingress",
        &["x".into(), "y".into()],
        &[
            Selector { role: "node".into(), field: "xyay".into(), ..Default::default() },
            Selector { role: "ingress".into(), field: "abc".into(), ..Default::default() },
            Selector { role: "ingress".into(), label: "cde".into(), ..Default::default() },
            Selector { role: "ingress".into(), label: "baaa".into(), ..Default::default() },
        ],
        &[
            "/apis/networking.k8s.io/v1/namespaces/x/ingresses?labelSelector=cde%2Cbaaa&fieldSelector=abc".into(),
            "/apis/networking.k8s.io/v1/namespaces/y/ingresses?labelSelector=cde%2Cbaaa&fieldSelector=abc".into(),
        ],
    );
}

#[test]
fn parse_bookmark() {
    let data = r#"{"kind": "Pod", "apiVersion": "v1", "metadata": {"resourceVersion": "12746"} }"#;
    let bm = super::url_watcher::parse_bookmark(data.as_bytes()).unwrap();
    assert_eq!(bm.metadata.resource_version, "12746", "unexpected resourceVersion");
}

const LIST_PODS: &str = r#"{"metadata":{"resourceVersion":"1"},"items":[
    {"metadata":{"name":"a","namespace":"default"},"spec":{"containers":[{"name":"c"}]},"status":{"podIP":"10.0.0.1","phase":"Running"}}]}"#;

fn pod_config(url: &str) -> SdConfig {
    SdConfig { api_server: url.to_owned(), role: "pod".into(), ..SdConfig::default() }
}

#[test]
fn configs_share_one_watch_and_stop_promptly() {
    let srv = api_server(&[("pod", LIST_PODS)], &[]);
    let (a, b) = (pod_config(&srv.url), pod_config(&srv.url));
    a.must_start("", &swc_func());
    b.must_start("", &swc_func());
    let count = |c: &SdConfig| c.get_scrape_work_objects().unwrap().unwrap().len();
    assert_eq!((count(&a), count(&b)), (1, 1));
    wait_for("the watch", || srv.open_responses() == 1);
    let watches = |srv: &Server| srv.requests().iter().filter(|r| r.path.contains("watch=1")).count();
    assert_eq!(watches(&srv), 1, "the configs must share the watch");
    assert_eq!(srv.requests().len(), 2, "one list and one watch");

    // A reload stops the previous config and starts the new one, which reuses the watch.
    a.must_stop();
    let c = pod_config(&srv.url);
    c.must_start("", &swc_func());
    assert_eq!(count(&c), 1);
    assert_eq!(watches(&srv), 1);

    let gw = c.api_watcher().unwrap().unwrap().gw.clone();
    b.must_stop();
    c.must_stop();
    let start = std::time::Instant::now();
    gw.stop();
    assert!(start.elapsed() < std::time::Duration::from_millis(500), "stop must interrupt the watch");
    wait_for("the watch to close", || srv.open_responses() == 0);
}

#[test]
fn secrets_stay_out_of_errors_and_yaml() {
    let v = esm_http::promauth::yaml::parse(
        "role: pod\napi_server: http://u:SEKRET1@127.0.0.1:1\nkubeconfig_file: /nonexistent\nbearer_token: SEKRET2\n",
    )
    .unwrap();
    let sdc = SdConfig::from_yaml(&v).unwrap();
    sdc.must_start("", &swc_func());
    let err = format!("{:#}", sdc.get_scrape_work_objects().unwrap().err().unwrap());
    let yaml = crate::yamlconv::emit(&sdc.to_yaml());
    for s in [err, yaml] {
        assert!(!s.contains("SEKRET"), "{s}");
    }
}

#[test]
fn watch_error_details_keep_the_code_and_a_plain_reason() {
    use super::url_watcher::error_details;
    let details = |object: serde_json::Value| error_details(&object);
    let status = serde_json::json!({"code": 403, "reason": "Forbidden", "message": "S3CRET"});
    assert_eq!(details(status), ", code=403, reason=Forbidden");
    assert_eq!(details(serde_json::json!({"code": "S3CRET", "reason": "S3CRET value"})), "");
}
