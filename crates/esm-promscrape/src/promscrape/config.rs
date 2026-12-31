use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use esm_protocol::promrelabel::{ParsedConfigs, parse_relabel_configs_data};
use esm_protocol::promutil::Labels;

use crate::ScrapeWork;
use crate::cluster;
use crate::config::{Config, ScrapeConfig, ScrapeWorkConfig};
use crate::discovery::{SD_KEYS, parse as parse_sd};

pub(super) const DEFAULT_SCRAPE_INTERVAL: Duration = Duration::from_secs(60);
pub(super) const DEFAULT_SCRAPE_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn max_scrape_size() -> i64 {
    crate::flags::MAX_SCRAPE_SIZE.get().n
}

pub(super) fn must_parse_relabel_configs(config: &str) -> Arc<ParsedConfigs> {
    Arc::new(parse_relabel_configs_data(config.as_bytes()).unwrap_or_else(|e| panic!("cannot parse {config:?}: {e:#}")))
}

fn parse(data: &str, path: &str) -> Config {
    let mut cfg = Config::default();
    cfg.parse_data(data.as_bytes(), path).unwrap_or_else(|e| panic!("cannot parse data: {e:#}"));
    cfg
}

pub(super) fn file_sd_scrape_work(data: &[u8], path: &str) -> Result<Vec<Arc<ScrapeWork>>> {
    let mut cfg = Config::default();
    cfg.parse_data(data, path).context("cannot parse data")?;
    Ok(cfg.get_file_sd_scrape_work(&[]))
}

pub(super) fn get_static_scrape_work(data: &[u8], path: &str) -> Result<Vec<Arc<ScrapeWork>>> {
    let mut cfg = Config::default();
    cfg.parse_data(data, path).context("cannot parse data")?;
    Ok(cfg.get_static_scrape_work())
}

/// Compares everything but the fields with internal state.
#[track_caller]
pub(super) fn check_equal_scrape_works(got: &[Arc<ScrapeWork>], want: &[ScrapeWork]) {
    assert_eq!(got.len(), want.len(), "unexpected number of ScrapeWork items");
    let comparable = |sw: &ScrapeWork| {
        // Listing all the fields makes new ones show up here.
        let ScrapeWork {
            scrape_url,
            scrape_interval,
            scrape_timeout,
            max_scrape_size,
            honor_labels,
            honor_timestamps,
            deny_redirects,
            original_labels: _,
            labels,
            external_labels,
            proxy_url,
            proxy_auth_config: _,
            auth_config: _,
            relabel_configs: _,
            metric_relabel_configs: _,
            sample_limit,
            disable_compression,
            disable_keep_alive,
            stream_parse,
            scrape_align_interval,
            scrape_offset,
            series_limit,
            label_limit,
            no_stale_markers,
            auth_token,
            unix_socket,
            job_name_original,
        } = sw;
        format!(
            "{:?}",
            (
                (scrape_url, scrape_interval, scrape_timeout, max_scrape_size, honor_labels, honor_timestamps),
                (deny_redirects, labels, external_labels, proxy_url, sample_limit, disable_compression),
                (disable_keep_alive, stream_parse, scrape_align_interval, scrape_offset, series_limit),
                (label_limit, no_stale_markers, auth_token, unix_socket, job_name_original),
            )
        )
    };
    for (i, (got, want)) in got.iter().zip(want).enumerate() {
        assert_eq!(comparable(got), comparable(want), "unexpected scrapeWork at position {i}");
    }
}

#[test]
fn merge_labels() {
    let f = |swc: ScrapeWorkConfig, target: &str, extra: &[(&str, &str)], meta: &[(&str, &str)], expected: &str| {
        let extra = Labels::from_map(extra.iter().copied());
        let meta = Labels::from_map(meta.iter().copied());
        let mut labels = Labels::new(0);
        crate::config::merge_labels(&mut labels, &swc, target, Some(&extra), Some(&meta));
        assert_eq!(labels.to_string(), expected);
    };
    let empty =
        r#"{__address__="foo",__metrics_path__="",__scheme__="",__scrape_interval__="",__scrape_timeout__="",job=""}"#;
    f(ScrapeWorkConfig::default(), "foo", &[], &[], empty);
    f(
        ScrapeWorkConfig::default(),
        "foo",
        &[("foo", "bar")],
        &[],
        r#"{__address__="foo",__metrics_path__="",__scheme__="",__scrape_interval__="",__scrape_timeout__="",foo="bar",job=""}"#,
    );
    f(
        ScrapeWorkConfig::default(),
        "foo",
        &[("job", "bar")],
        &[],
        r#"{__address__="foo",__metrics_path__="",__scheme__="",__scrape_interval__="",__scrape_timeout__="",job="bar"}"#,
    );
    f(
        ScrapeWorkConfig {
            job_name: "xyz".into(),
            scheme: "https".into(),
            metrics_path: "/foo/bar".into(),
            scrape_interval_string: "15s".into(),
            scrape_timeout_string: "10s".into(),
            ..ScrapeWorkConfig::default()
        },
        "foo",
        &[],
        &[],
        r#"{__address__="foo",__metrics_path__="/foo/bar",__scheme__="https",__scrape_interval__="15s",__scrape_timeout__="10s",job="xyz"}"#,
    );
    f(
        ScrapeWorkConfig {
            job_name: "xyz".into(),
            scheme: "https".into(),
            metrics_path: "/foo/bar".into(),
            ..ScrapeWorkConfig::default()
        },
        "foo",
        &[("job", "extra_job"), ("foo", "extra_foo"), ("a", "xyz")],
        &[("__meta_x", "y")],
        r#"{__address__="foo",__meta_x="y",__metrics_path__="/foo/bar",__scheme__="https",__scrape_interval__="",__scrape_timeout__="",a="xyz",foo="extra_foo",job="extra_job"}"#,
    );
}

#[test]
fn scrape_config_unmarshal_marshal() {
    let f = |data: &str| {
        let data = data.trim();
        let mut cfg = Config::default();
        let scs = cfg.unmarshal(data.as_bytes(), true).unwrap_or_else(|e| panic!("parse error: {e:#}\ndata:\n{data}"));
        let result = cfg.marshal_with(scs.iter().flatten());
        assert_eq!(result.trim(), data, "unexpected marshaled config");
    };
    f(r#"
global:
  scrape_interval: 10s
"#);
    f(r#"
scrape_config_files:
- foo
- bar
"#);
    f(r#"
scrape_configs:
- job_name: foo
  scrape_timeout: 1.5s
  static_configs:
  - targets:
    - foo
    - bar
    labels:
      foo: bar
"#);
    f(r#"
scrape_configs:
- job_name: foo
  honor_labels: true
  honor_timestamps: true
  scheme: https
  params:
    foo:
    - x
  authorization:
    type: foobar
  headers:
  - 'TenantID: fooBar'
  - 'X: y:z'
  relabel_configs:
  - source_labels: [abc]
  static_configs:
  - targets:
    - foo
  scrape_align_interval: 1h30m0s
  proxy_bearer_token_file: file.txt
  proxy_headers:
  - 'My-Auth-Header: top-secret'
"#);
    f(r#"
global:
  scrape_interval: 10s
  relabel_configs:
  - source_labels: [job]
    target_label: job
    regex: (.+)
    replacement: prefix-${1}
  metric_relabel_configs:
  - action: labeldrop
    source_labels: [id]
"#);
    f(r#"
scrape_configs:
- job_name: vultr
  vultr_sd_configs:
  - port: 80
"#);
}

/// Secrets are masked, unlike in Go, where only some of them are.
#[test]
fn marshaled_config_hides_secrets() {
    let data = r#"
scrape_configs:
- job_name: a
  basic_auth: {username: u, password: hunter1}
  tls_config: {key: hunter2}
  headers: ['Authorization: hunter3', 'X-Other: y']
  proxy_url: http://u:hunter4@proxy:8080
  params: {authKey: [hunter5]}
  static_configs:
  - targets: ['http://u:hunter6@h/metrics']
  consul_sd_configs:
  - {token: hunter7, password: hunter8}
"#;
    let mut cfg = Config::default();
    let scs = cfg.unmarshal(data.as_bytes(), true).unwrap();
    let out = cfg.marshal_with(scs.iter().flatten());
    assert!(!out.contains("hunter"), "{out}");
    assert!(out.contains("X-Other: y") && out.contains("<secret>"), "{out}");
}

#[test]
fn errors_and_instance_labels_hide_secrets() {
    let f = |job: &str| {
        let data = format!("scrape_configs:\n- job_name: a\n  {job}\n");
        let mut cfg = Config::default();
        let scs = cfg.unmarshal(data.as_bytes(), true).map(|_| ());
        let shown = match scs {
            Err(e) => format!("{e:#}"),
            Ok(()) => String::new(),
        };
        assert!(!shown.contains("hunter"), "{shown}");
    };
    f("proxy_url: ftp://u:hunter1@h");

    let sws = get_static_scrape_work(
        b"scrape_configs:\n- job_name: a\n  static_configs:\n  - targets: ['http://u:hunter2@h:1/m']\n",
        "x",
    )
    .unwrap();
    assert_eq!(sws[0].labels.to_string(), r#"{instance="h:1",job="a"}"#);
}

#[test]
fn get_cluster_member_nums_for_scrape_work() {
    let f = |key: &str, members: i64, replication: i64, expected: &[i64]| {
        let got = cluster::get_cluster_member_nums_for_scrape_work(key.as_bytes(), members, replication);
        assert_eq!(got, expected, "{key} {members} {replication}");
    };
    // Disabled clustering
    f("foo", 0, 0, &[0]);
    f("foo", 0, 0, &[0]);

    // A cluster with 2 nodes with disabled replication
    f("baz", 2, 0, &[0]);
    f("foo", 2, 0, &[1]);

    // A cluster with 2 nodes with replicationFactor=2
    f("baz", 2, 2, &[0, 1]);
    f("foo", 2, 2, &[1, 0]);

    // A cluster with 3 nodes with replicationFactor=2
    f("abc", 3, 2, &[0, 1]);
    f("bar", 3, 2, &[1, 2]);
    f("foo", 3, 2, &[2, 0]);
}

#[test]
fn append_scrape_work_key_shard_by_labels() {
    let f = |labels: &[(&str, &str)], shard_by: &[&str], expected: &str| {
        cluster::set_shard_by_labels(&shard_by.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
        let mut key = Vec::new();
        cluster::append_scrape_work_key(&mut key, &Labels::from_map(labels.iter().copied()));
        cluster::set_shard_by_labels(&[]);
        assert_eq!(String::from_utf8_lossy(&key), expected, "{labels:?} {shard_by:?}");
    };
    let abcd = [("a", "aa"), ("b", "bb"), ("c", "cc"), ("d", "dd")];

    // didn't specify -promscrape.cluster.shardByLabels, so all labels will be used for sharding
    f(&abcd, &[], "a=aa,b=bb,c=cc,d=dd,");

    // match all labels in -promscrape.cluster.shardByLabels, so label "a" and "c" will be used for sharding
    f(&abcd, &["a", "c"], "a=aa,c=cc,");

    // match all labels in -promscrape.cluster.shardByLabels, so label "a" and "c" will be used for sharding even if they're not in order in -promscrape.cluster.shardByLabels.
    f(&abcd, &["c", "a"], "a=aa,c=cc,");

    // match part of labels in -promscrape.cluster.shardByLabels, label "a" and "c" will be used for sharding
    f(&[("a", "aa"), ("c", "cc"), ("d", "dd")], &["a", "b", "c"], "a=aa,c=cc,");

    // none of labels in -promscrape.cluster.shardByLabels is matched, so all labels will be used for sharding
    f(&[("d", "dd"), ("e", "ee")], &["a", "b", "c"], "d=dd,e=ee,");
}

#[test]
fn load_static_configs() {
    let scs = crate::config::load_static_configs("testdata/file_sd.json").unwrap();
    assert!(!scs.is_empty(), "expecting non-zero static configs");

    // Try loading non-existing file
    assert!(crate::config::load_static_configs("testdata/non-exsiting-file").is_err());

    // Try loading invalid file
    assert!(crate::config::load_static_configs("testdata/prometheus.yml").is_err());
}

#[test]
fn load_config() {
    crate::config::load_config("testdata/prometheus.yml").unwrap_or_else(|e| panic!("{e:#}"));
    crate::config::load_config("testdata/prometheus-with-scrape-config-files.yml").unwrap_or_else(|e| panic!("{e:#}"));

    // Try loading non-existing file
    assert!(crate::config::load_config("testdata/non-existing-file").is_err());

    // Try loading invalid file
    assert!(crate::config::load_config("testdata/file_sd_1.yml").is_err());
}

fn target(url: &str, instance: &str, job: &str) -> ScrapeWork {
    ScrapeWork {
        scrape_url: url.into(),
        scrape_interval: DEFAULT_SCRAPE_INTERVAL,
        scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
        max_scrape_size: max_scrape_size(),
        labels: Labels::from_map([("instance", instance), ("job", job)]),
        job_name_original: job.into(),
        ..ScrapeWork::default()
    }
}

#[test]
fn address_with_full_url() {
    let cfg = parse(
        r#"
scrape_configs:
- job_name: abc
  metrics_path: /foo/bar
  scheme: https
  params:
    x: [y]
  static_configs:
  - targets:
    # the following targets are scraped by the provided urls
    - 'http://host1/metric/path1'
    - 'https://host2/metric/path2'
    - 'http://host3:1234/metric/path3?arg1=value1'
    # the following target is scraped by <scheme>://host4:1234<metrics_path>
    - host4:1234
"#,
        "sss",
    );
    check_equal_scrape_works(
        &cfg.get_static_scrape_work(),
        &[
            target("http://host1/metric/path1?x=y", "host1:80", "abc"),
            target("https://host2/metric/path2?x=y", "host2:443", "abc"),
            target("http://host3:1234/metric/path3?arg1=value1&x=y", "host3:1234", "abc"),
            target("https://host4:1234/foo/bar?x=y", "host4:1234", "abc"),
        ],
    );
}

#[test]
fn blackbox_exporter() {
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/684
    let cfg = parse(
        r#"
scrape_configs:
  - job_name: 'blackbox'
    metrics_path: /probe
    params:
      module: [dns_udp_example]  # Look for  dns response
    static_configs:
      - targets:
        - 8.8.8.8
    relabel_configs:
      - source_labels: [__address__]
        target_label: __param_target
      - source_labels: [__param_target]
        target_label: instance
      - target_label: __address__
        replacement: black:9115  # The blackbox exporter's real hostname:port.%
"#,
        "sss",
    );
    check_equal_scrape_works(
        &cfg.get_static_scrape_work(),
        &[target("http://black:9115/probe?module=dns_udp_example&target=8.8.8.8", "8.8.8.8", "blackbox")],
    );
}

#[test]
fn get_scrape_work_generic() {
    let cfg = parse(
        r#"
scrape_configs:
- job_name: foo
  static_configs:
  - targets: [unused]
"#,
        "sss",
    );
    // `Ok` is the address of the discovered target.
    type Sd = Result<&'static str, &'static str>;
    let f = |sdcs: &[Sd], prev: &[Arc<ScrapeWork>], expected: &[&str]| {
        let sws = cfg.get_scrape_work_generic(
            |_, visitor| {
                for sdc in sdcs {
                    visitor(&|_: &str| {
                        let addr = sdc.map_err(|e| anyhow!(e))?;
                        Ok(vec![Labels::from_map([("__address__", addr)])])
                    });
                }
            },
            "test_sd_config",
            prev,
        );
        let urls: Vec<&str> = sws.iter().map(|sw| sw.scrape_url.as_str()).collect();
        assert_eq!(urls, expected);
    };
    let prev = [Arc::new(ScrapeWork {
        scrape_url: "http://prev:80/metrics".into(),
        job_name_original: "foo".into(),
        ..ScrapeWork::default()
    })];

    // Successfully discovered targets replace the previous ones.
    f(&[Ok("host1:80")], &prev, &["http://host1:80/metrics"]);

    // If all the sd_configs fail, then the previous targets are preserved.
    f(&[Err("some error"), Err("some error")], &prev, &["http://prev:80/metrics"]);

    // If at least a single sd_config succeeds, then its targets are used without the previous ones.
    f(&[Err("some error"), Ok("host1:80")], &prev, &["http://host1:80/metrics"]);

    // If the sd_configs are removed from the job, then the previous targets must be dropped.
    f(&[], &prev, &[]);
}

fn equal_static_config_for_scrape_works(a: &[Arc<ScrapeWork>], b: &[Arc<ScrapeWork>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.key() == b.key())
}

#[test]
fn get_file_sd_scrape_work() {
    let file_sd = |file: &str| {
        parse(&format!("\nscrape_configs:\n- job_name: foo\n  file_sd_configs:\n  - files: [{file}]\n"), "sss")
    };
    let sws = file_sd("testdata/file_sd.json").get_file_sd_scrape_work(&[]);
    assert!(equal_static_config_for_scrape_works(&sws, &sws));

    // Load another static config
    let sws_new = file_sd("testdata/file_sd_1.yml").get_file_sd_scrape_work(&sws);
    assert!(!equal_static_config_for_scrape_works(&sws_new, &sws));

    // Try loading invalid static config
    let sws = file_sd("testdata/prometheus.yml").get_file_sd_scrape_work(&sws_new);
    assert!(sws.is_empty());

    // Empty target in static config
    let sws = file_sd("testdata/empty_target_file_sd.yml").get_file_sd_scrape_work(&sws_new);
    assert!(sws.is_empty());
}

#[test]
fn get_static_scrape_work_failure() {
    let f = |data: &str| {
        assert!(get_static_scrape_work(data.as_bytes(), "non-existing-file").is_err(), "{data}");
    };

    // incorrect yaml
    f("foo bar baz");

    // yaml with unsupported fields
    f("foo: bar");
    f(r#"
scrape_configs:
- foo: bar
"#);

    // invalid scrape_config_files contents
    f(r#"
scrape_config_files:
- job_name: aa
  static_configs:
  - targets: ["s"]
"#);

    // null scrape config
    f(r#"
scrape_configs:
- null
"#);

    // Duplicate job_name
    f(r#"
scrape_configs:
- job_name: foo
  static_configs:
    targets: ["foo"]
- job_name: foo
  static_configs:
    targets: ["bar"]
"#);
}

/// Go compares the JSON of a config and of its clone, which is equality here.
#[test]
fn scrape_config_clone() {
    let f = |sc: &ScrapeConfig| {
        let copy = sc.clone();
        assert!(copy == *sc, "unexpected cloned result");
    };

    f(&ScrapeConfig::default());

    let mut cfg = Config::default();
    let mut scs = cfg
        .unmarshal(
            br#"
scrape_configs:
- job_name: foo
  scrape_interval: 47s
  honor_labels: true
  params: {foo: [bar, baz]}
  authorization: {credentials: foo}
  basic_auth: {username: user_x, password: pass_x}
  bearer_token: zx
  oauth2:
    client_secret: aa
    scopes: [foo, bar]
    tls_config: {cert_file: foo}
  tls_config: {key_file: aaa}
  proxy_url: https://foo.bar:3434/assdf/dsfd?sdf=dsf
  relabel_configs:
  - source_labels: [foo, aaa]
    regex: "foo\nbar"
    if: '{foo=~"bar",baz!="z"}'
  sample_limit: 10
  gce_sd_configs:
  - project: foo
    zone: [a, b]
  stream_parse: true
  proxy_bearer_token_file: foo
"#,
            true,
        )
        .unwrap();
    f(&scs.remove(0).unwrap());
}

#[test]
fn changed_secrets_change_the_config() {
    let job = |password: &str| {
        let data = format!("scrape_configs:\n- job_name: a\n  consul_sd_configs:\n  - token: {password}\n");
        let mut cfg = Config::default();
        cfg.unmarshal(data.as_bytes(), true).unwrap().remove(0).unwrap()
    };
    assert!(job("a") == job("a"));
    assert!(job("a") != job("b"));
}

#[test]
fn every_sd_key_is_accepted() {
    for kind in 0..SD_KEYS.len() {
        let v = esm_http::promauth::yaml::parse("{}").unwrap();
        assert!(parse_sd(kind, &v, true).is_ok());
    }
    let keys: BTreeMap<_, _> = SD_KEYS.iter().enumerate().map(|(i, k)| (k, i)).collect();
    assert_eq!(keys.len(), SD_KEYS.len());
}

#[test]
fn scrape_timeout_limit() {
    let f = |job_config: &str, expected: Duration| {
        let data = format!(
            r#"
global:
  scrape_interval: 1m
  scrape_timeout: 1m
scrape_configs:
- job_name: example
  static_configs:
  - targets: [localhost:8428]
{job_config}"#
        );
        let sws = get_static_scrape_work(data.as_bytes(), "scrape.yml").unwrap();
        assert_eq!(sws.len(), 1);
        assert_eq!(sws[0].scrape_timeout, expected, "{job_config}");
    };

    f("  scrape_timeout: 2m\n", Duration::from_secs(60));

    f("  scrape_interval: 30s\n", Duration::from_secs(30));

    f("  relabel_configs:\n  - target_label: __scrape_timeout__\n    replacement: 5m\n", Duration::from_secs(60));
}

#[test]
fn non_positive_scrape_duration_labels() {
    let f = |label_name: &str, replacement: &str| {
        let data = format!(
            r#"
global:
  scrape_interval: 1m
  scrape_timeout: 10s
scrape_configs:
- job_name: example
  static_configs:
  - targets: [localhost:8428]
  relabel_configs:
  - target_label: {label_name}
    replacement: {replacement}
"#
        );
        let sws = get_static_scrape_work(data.as_bytes(), "scrape.yml").unwrap();
        assert!(sws.is_empty(), "unexpected targets for {label_name}={replacement}");
    };

    f("__scrape_interval__", "0s");
    f("__scrape_interval__", "-1m");
}
