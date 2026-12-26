use std::collections::BTreeMap;

use super::*;
use crate::discovery::SdConfig as _;
use crate::discovery::testutil::{Server, ok};

#[test]
fn new_api_config() {
    let f = |url: &str, query: &str, include_parameters: bool, port: i64, want_err: bool| {
        let sdc = SdConfig { url: url.into(), query: query.into(), include_parameters, port, ..SdConfig::default() };
        assert_eq!(sdc.new_api("").is_err(), want_err, "url={url:?} query={query:?}");
    };
    f(
        "https://puppetdb.example.com",
        r#"resources { type = "Class" and title = "Prometheus::Node_exporter" }"#,
        true,
        9100,
        false,
    );
    f("", r#"resources { type = "Class" and title = "Prometheus::Node_exporter" }"#, true, 9100, true);
    f("https://puppetdb.example.com", "", true, 9100, true);
    f("ftp://invalid.url", r#"resources { type = "Class" and title = "Prometheus::Node_exporter" }"#, true, 9100, true);
}

const JSON_RESPONSE: &str = r#"[
   {
      "certname": "edinburgh.example.com",
      "environment": "prod",
      "exported": false,
      "file": "/etc/puppetlabs/code/environments/prod/modules/upstream/apache/manifests/init.pp",
      "line": 384,
      "parameters": {
         "access_log": true,
         "access_log_file": "ssl_access_log",
         "additional_includes": [ ],
         "directoryindex": "",
         "docroot": "/var/www/html",
         "ensure": "absent",
         "options": [
            "Indexes",
            "FollowSymLinks",
            "MultiViews"
         ],
         "php_flags": { },
         "labels": {
            "alias": "edinburgh"
         },
         "scriptaliases": [
            {
               "alias": "/cgi-bin",
               "path": "/var/www/cgi-bin"
            }
         ],
         "port": 22,
         "pi": 3.141592653589793,
         "buckets": [
            0,
            2,
            5
         ],
         "coordinates": [
            60.13464726551357,
            -2.0513768021728893
         ]
      },
      "resource": "49af83866dc5a1518968b68e58a25319107afe11",
      "tags": [
         "roles::hypervisor",
         "apache",
         "apache::vhost",
         "class",
         "default-ssl",
         "profile_hypervisor",
         "vhost",
         "profile_apache",
         "hypervisor",
         "__node_regexp__edinburgh",
         "roles",
         "node"
      ],
      "title": "default-ssl",
      "type": "Apache::Vhost"
   }
]"#;

/// Labels from <https://github.com/prometheus/prometheus/blob/685493187ec5f5734777769f595cf8418d49900d/discovery/puppetdb/puppetdb_test.go#L110>
#[test]
fn sd_config_get_labels() {
    let srv = Server::new(|_| ok(JSON_RESPONSE));
    let sdc = SdConfig {
        url: srv.url.clone(),
        query: "vhosts".into(),
        port: 9100,
        include_parameters: true,
        ..SdConfig::default()
    };
    let want = BTreeMap::from([
        ("__address__", "edinburgh.example.com:9100"),
        ("__meta_puppetdb_query", "vhosts"),
        ("__meta_puppetdb_certname", "edinburgh.example.com"),
        ("__meta_puppetdb_environment", "prod"),
        ("__meta_puppetdb_exported", "false"),
        ("__meta_puppetdb_file", "/etc/puppetlabs/code/environments/prod/modules/upstream/apache/manifests/init.pp"),
        ("__meta_puppetdb_parameter_access_log", "true"),
        ("__meta_puppetdb_parameter_access_log_file", "ssl_access_log"),
        ("__meta_puppetdb_parameter_buckets", "0,2,5"),
        ("__meta_puppetdb_parameter_coordinates", "60.13464726551357,-2.0513768021728893"),
        ("__meta_puppetdb_parameter_docroot", "/var/www/html"),
        ("__meta_puppetdb_parameter_ensure", "absent"),
        ("__meta_puppetdb_parameter_labels_alias", "edinburgh"),
        ("__meta_puppetdb_parameter_options", "Indexes,FollowSymLinks,MultiViews"),
        ("__meta_puppetdb_parameter_pi", "3.141592653589793"),
        ("__meta_puppetdb_parameter_port", "22"),
        ("__meta_puppetdb_resource", "49af83866dc5a1518968b68e58a25319107afe11"),
        (
            "__meta_puppetdb_tags",
            ",roles::hypervisor,apache,apache::vhost,class,default-ssl,profile_hypervisor,vhost,profile_apache,hypervisor,__node_regexp__edinburgh,roles,node,",
        ),
        ("__meta_puppetdb_title", "default-ssl"),
        ("__meta_puppetdb_type", "Apache::Vhost"),
    ]);
    let result = sdc.get_labels("").unwrap();
    assert_eq!(result.len(), 1);
    let got: BTreeMap<String, String> = result[0]
        .labels
        .iter()
        .map(|l| (String::from_utf8_lossy(&l.name).into_owned(), String::from_utf8_lossy(&l.value).into_owned()))
        .collect();
    let want: BTreeMap<String, String> = want.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    assert_eq!(got, want);
    sdc.must_stop();
}
