use super::*;
use crate::discovery::SdConfig as _;
use crate::discovery::testutil::{Reply, Server, labels, wait_for};
use crate::discoveryutil::test_equal_labelss;

#[test]
fn get_api_server_path_success() {
    let f = |server: &str, want_server: &str, want_path: &str| {
        let (server, path) = get_api_server_path(server).unwrap();
        assert_eq!((server.as_str(), path.as_str()), (want_server, want_path));
    };
    f("http://localhost:5676", "http://localhost:5676", "/v3/discovery:monitoringassignments");
    f("http://localhost:5676/", "http://localhost:5676", "/v3/discovery:monitoringassignments");
    f("https://foo.bar:1234/a/b", "https://foo.bar:1234", "/a/b/v3/discovery:monitoringassignments");
    f(
        "https://foo.bar:1234/a/b?c=d&arg2=value2",
        "https://foo.bar:1234",
        "/a/b/v3/discovery:monitoringassignments?c=d&arg2=value2",
    );
    f("foo.bar", "http://foo.bar", "/v3/discovery:monitoringassignments");
    f("foo.bar:1234/a/b", "http://foo.bar:1234", "/a/b/v3/discovery:monitoringassignments");
    f(
        "foo.bar:1234/a/b?c=d&arg2=value2",
        "http://foo.bar:1234",
        "/a/b/v3/discovery:monitoringassignments?c=d&arg2=value2",
    );
}

#[test]
fn get_api_config_failure() {
    // An empty and an invalid server URL.
    for server in ["", ":"] {
        let sdc = SdConfig { server: server.into(), ..SdConfig::default() };
        assert!(sdc.new_api(".").is_err(), "expecting non-nil error for {server:?}");
    }
}

#[test]
fn parse_targets_labels() {
    let data = r#"{
    "version_info":"5dc9a5dd-2091-4426-a886-dfdc24fc99d7",
    "resources":[
       {
          "@type":"type.googleapis.com/kuma.observability.v1.MonitoringAssignment",
          "mesh":"default",
          "service":"redis",
          "labels":{ "test":"test1" },
          "targets":[
             {
                "name":"redis",
                "scheme":"http",
                "address":"127.0.0.1:5670",
                "metrics_path":"/metrics",
                "labels":{ "kuma_io_protocol":"tcp" }
             }
          ]
       },
       {
          "@type":"type.googleapis.com/kuma.observability.v1.MonitoringAssignment",
          "mesh":"default",
          "service":"app",
          "labels":{ "test":"test2" },
          "targets":[
             {
                "name":"app",
                "scheme":"https",
                "address":"127.0.0.1:5671",
                "metrics_path":"/metrics/abc",
                "labels":{ "kuma_io_protocol":"http" }
             }
          ]
       }
    ],
    "type_url":"type.googleapis.com/kuma.observability.v1.MonitoringAssignment",
    "nonce": "foobar"
 }"#;
    let (got, version_info, nonce) = super::parse_targets_labels(data.as_bytes()).unwrap();
    test_equal_labelss(
        &got,
        &vec![
            labels(&[
                ("__address__", "127.0.0.1:5670"),
                ("__meta_kuma_dataplane", "redis"),
                ("__meta_kuma_label_kuma_io_protocol", "tcp"),
                ("__meta_kuma_label_test", "test1"),
                ("__meta_kuma_mesh", "default"),
                ("__meta_kuma_service", "redis"),
                ("__metrics_path__", "/metrics"),
                ("__scheme__", "http"),
                ("instance", "redis"),
            ]),
            labels(&[
                ("__address__", "127.0.0.1:5671"),
                ("__meta_kuma_dataplane", "app"),
                ("__meta_kuma_label_kuma_io_protocol", "http"),
                ("__meta_kuma_label_test", "test2"),
                ("__meta_kuma_mesh", "default"),
                ("__meta_kuma_service", "app"),
                ("__metrics_path__", "/metrics/abc"),
                ("__scheme__", "https"),
                ("instance", "app"),
            ]),
        ],
    );
    assert_eq!(version_info, "5dc9a5dd-2091-4426-a886-dfdc24fc99d7");
    assert_eq!(nonce, "foobar");
}

#[test]
fn posts_the_request_and_stops() {
    let srv = Server::new(|req| {
        if req.body.contains("\"version_info\":\"\"") {
            return Reply::Full(
                200,
                Vec::new(),
                r#"{"version_info":"1","resources":[{"targets":[{"address":"a:1"}]}]}"#.into(),
            );
        }
        Reply::Full(304, Vec::new(), String::new())
    });
    let sdc = SdConfig { server: srv.url.clone(), client_id: "me".into(), ..SdConfig::default() };
    assert_eq!(sdc.get_labels(".").unwrap().len(), 1);
    let req = &srv.requests()[0];
    assert_eq!((req.method.as_str(), req.path.as_str()), ("POST", "/v3/discovery:monitoringassignments"));
    assert!(req.body.contains(r#""node":{"id":"me"}"#), "{}", req.body);
    let api = sdc.new_api(".").unwrap();
    api.watcher.update_targets_labels().unwrap();
    assert_eq!(api.watcher.labels.lock().len(), 1, "a 304 keeps the targets");
    wait_for("the requests", || srv.requests().len() == 3);
    SdConfig::stop(&api);
    sdc.must_stop();
}
