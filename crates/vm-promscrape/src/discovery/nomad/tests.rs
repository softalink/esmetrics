use super::*;
use crate::discovery::testutil::{Reply, Server, labels, wait_for};
use crate::discoveryutil::test_equal_labelss;

#[test]
fn parse_services_failure() {
    for s in ["", "[1,23]", r#"{"items":[{"metadata":1}]}"#] {
        assert!(parse_services(s.as_bytes()).is_err(), "expecting non-nil error for {s:?}");
    }
}

#[test]
fn parse_service_nodes_success() {
    let data = r#"
	[
		{
			"ID": "_nomad-task-1a321d90-79b5-681f-e6fa-8a43c8ec6b69-web-doggo-web-http",
			"ServiceName": "doggo-web",
			"Namespace": "default",
			"NodeID": "9e02c85b-db59-45f1-ddee-40d0317bd33d",
			"Datacenter": "dc1",
			"JobID": "doggo",
			"AllocID": "1a321d90-79b5-681f-e6fa-8a43c8ec6b69",
			"Tags": [
				"doggo",
				"web"
			],
			"Address": "192.168.29.76",
			"Port": 23761,
			"CreateIndex": 402,
			"ModifyIndex": 402
		}
	]
"#;
    let sns = parse_services(data.as_bytes()).unwrap();
    assert_eq!(sns.len(), 1);
    test_equal_labelss(
        &[sns[0].target_labels(",")],
        &vec![labels(&[
            ("__address__", "192.168.29.76:23761"),
            ("__meta_nomad_dc", "dc1"),
            ("__meta_nomad_node_id", "9e02c85b-db59-45f1-ddee-40d0317bd33d"),
            ("__meta_nomad_address", "192.168.29.76"),
            ("__meta_nomad_namespace", "default"),
            ("__meta_nomad_service", "doggo-web"),
            ("__meta_nomad_service_address", "192.168.29.76"),
            ("__meta_nomad_service_alloc_id", "1a321d90-79b5-681f-e6fa-8a43c8ec6b69"),
            ("__meta_nomad_service_id", "_nomad-task-1a321d90-79b5-681f-e6fa-8a43c8ec6b69-web-doggo-web-http"),
            ("__meta_nomad_service_job_id", "doggo"),
            ("__meta_nomad_service_port", "23761"),
            ("__meta_nomad_tag_doggo", ""),
            ("__meta_nomad_tag_web", ""),
            ("__meta_nomad_tagpresent_doggo", "true"),
            ("__meta_nomad_tagpresent_web", "true"),
            ("__meta_nomad_tags", ",doggo,web,"),
        ])],
    );
}

#[test]
fn stop_interrupts_the_blocking_queries() {
    let srv = Server::new(|req| {
        if !req.path.contains("index=0&") {
            return Reply::Hang;
        }
        let body = if req.path.starts_with("/v1/services") {
            r#"[{"Namespace":"default","Services":[{"ServiceName":"web"}]}]"#
        } else {
            r#"[{"ServiceName":"web","Address":"10.0.0.1","Port":80}]"#
        };
        Reply::Full(200, vec![("X-Nomad-Index".to_owned(), "7".to_owned())], body.to_owned())
    });
    let client = HttpSettings::default().new_client(".", &srv.url).unwrap();
    let watcher = Watcher::new(Nomad {
        client,
        tag_separator: ",".into(),
        query_args: "?region=global".into(),
        interval: Duration::from_millis(10),
    });
    assert_eq!(watcher.snapshot()["web"].len(), 1);
    wait_for("both blocking queries", || srv.open_responses() == 2);
    let start = std::time::Instant::now();
    watcher.stop();
    assert!(start.elapsed() < Duration::from_secs(2), "stop took {:?}", start.elapsed());
    wait_for("the connections to close", || srv.open_responses() == 0);
}
