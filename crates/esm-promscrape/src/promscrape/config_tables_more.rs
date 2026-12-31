//! The second half of the `TestGetStaticScrapeWorkSuccess` rows.
use std::sync::Arc;
use std::time::Duration;

use esm_protocol::promutil::Labels;

use super::config::{DEFAULT_SCRAPE_INTERVAL, DEFAULT_SCRAPE_TIMEOUT, get_static_scrape_work, max_scrape_size};
use crate::ScrapeWork;
use crate::flags::SeriesLimitPerTargetOverride;

pub(super) fn static_scrape_work_rows(f: &dyn Fn(&str, &[ScrapeWork])) {
    // Scrape config with non-existing cert_file must be properly parsed, since the cert_file can become valid later
    f(
        r#"
scrape_configs:
- job_name: aa
  tls_config:
    cert_file: non/extising/file
  static_configs:
  - targets: ["s"]
"#,
        &[ScrapeWork {
            scrape_url: "http://s/metrics".into(),
            scrape_interval: DEFAULT_SCRAPE_INTERVAL,
            scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
            max_scrape_size: max_scrape_size(),
            labels: Labels::from_map([("instance", "s:80"), ("job", "aa")]),
            job_name_original: "aa".into(),
            ..ScrapeWork::default()
        }],
    );
    // Scrape config with non-existing key_file must be properly parsed, since the key_file can become valid later
    f(
        r#"
scrape_configs:
- job_name: aa
  tls_config:
    key_file: non/extising/file
  static_configs:
  - targets: ["s"]
"#,
        &[ScrapeWork {
            scrape_url: "http://s/metrics".into(),
            scrape_interval: DEFAULT_SCRAPE_INTERVAL,
            scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
            max_scrape_size: max_scrape_size(),
            labels: Labels::from_map([("instance", "s:80"), ("job", "aa")]),
            job_name_original: "aa".into(),
            ..ScrapeWork::default()
        }],
    );
    // Scrape configs that include a password but omit the username should still be parsed correctly
    f(
        r#"
scrape_configs:
- job_name: x
  basic_auth:
    password: sss
  static_configs:
  - targets: ["a"]
"#,
        &[ScrapeWork {
            scrape_url: "http://a/metrics".into(),
            scrape_interval: DEFAULT_SCRAPE_INTERVAL,
            scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
            max_scrape_size: max_scrape_size(),
            labels: Labels::from_map([("instance", "a:80"), ("job", "x")]),
            job_name_original: "x".into(),
            ..ScrapeWork::default()
        }],
    );
    f(
        r#"
scrape_configs:
- job_name: foo
  static_configs:
  - targets: ["foo.bar:1234"]
"#,
        &[ScrapeWork {
            scrape_url: "http://foo.bar:1234/metrics".into(),
            scrape_interval: DEFAULT_SCRAPE_INTERVAL,
            scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
            max_scrape_size: max_scrape_size(),
            labels: Labels::from_map([("instance", "foo.bar:1234"), ("job", "foo")]),
            job_name_original: "foo".into(),
            ..ScrapeWork::default()
        }],
    );
    f(
        r#"
global:
  external_labels:
    datacenter: foobar
    jobs: xxx
scrape_configs:
- job_name: foo
  static_configs:
  - targets: ["foo.bar:1234"]
"#,
        &[ScrapeWork {
            scrape_url: "http://foo.bar:1234/metrics".into(),
            scrape_interval: DEFAULT_SCRAPE_INTERVAL,
            scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
            max_scrape_size: max_scrape_size(),
            labels: Labels::from_map([("instance", "foo.bar:1234"), ("job", "foo")]),
            external_labels: Some(Arc::new(Labels::from_map([("datacenter", "foobar"), ("jobs", "xxx")]))),
            job_name_original: "foo".into(),
            ..ScrapeWork::default()
        }],
    );
    f(
        r#"
global:
  scrape_interval: 8s
  scrape_timeout: 34s
scrape_configs:
- job_name: foo
  scrape_interval: 54s
  scrape_timeout: 12s
  metrics_path: /foo/bar
  scheme: https
  honor_labels: true
  honor_timestamps: true
  follow_redirects: false
  params:
    p: ["x&y", "="]
    xaa:
  proxy_url: http://foo.bar
  static_configs:
  - targets: ["foo.bar", "aaa"]
    labels:
      x: y
      __scrape_timeout__: "5s"
- job_name: qwer
  tls_config:
    server_name: foobar
    insecure_skip_verify: true
  static_configs:
  - targets: [1.2.3.4]
- job_name: asdf
  static_configs:
  - targets: [foobar]
"#,
        &[
            ScrapeWork {
                scrape_url: "https://foo.bar/foo/bar?p=x%26y&p=%3D".into(),
                scrape_interval: Duration::from_millis(54000),
                scrape_timeout: Duration::from_millis(5000),
                max_scrape_size: max_scrape_size(),
                honor_labels: true,
                honor_timestamps: true,
                deny_redirects: true,
                labels: Labels::from_map([("instance", "foo.bar:443"), ("job", "foo"), ("x", "y")]),
                proxy_url: Some("http://foo.bar".parse().unwrap()),
                job_name_original: "foo".into(),
                ..ScrapeWork::default()
            },
            ScrapeWork {
                scrape_url: "https://aaa/foo/bar?p=x%26y&p=%3D".into(),
                scrape_interval: Duration::from_millis(54000),
                scrape_timeout: Duration::from_millis(5000),
                max_scrape_size: max_scrape_size(),
                honor_labels: true,
                honor_timestamps: true,
                deny_redirects: true,
                labels: Labels::from_map([("instance", "aaa:443"), ("job", "foo"), ("x", "y")]),
                proxy_url: Some("http://foo.bar".parse().unwrap()),
                job_name_original: "foo".into(),
                ..ScrapeWork::default()
            },
            ScrapeWork {
                scrape_url: "http://1.2.3.4/metrics".into(),
                scrape_interval: Duration::from_millis(8000),
                scrape_timeout: Duration::from_millis(8000),
                max_scrape_size: max_scrape_size(),
                labels: Labels::from_map([("instance", "1.2.3.4:80"), ("job", "qwer")]),
                job_name_original: "qwer".into(),
                ..ScrapeWork::default()
            },
            ScrapeWork {
                scrape_url: "http://foobar/metrics".into(),
                scrape_interval: Duration::from_millis(8000),
                scrape_timeout: Duration::from_millis(8000),
                max_scrape_size: max_scrape_size(),
                labels: Labels::from_map([("instance", "foobar:80"), ("job", "asdf")]),
                job_name_original: "asdf".into(),
                ..ScrapeWork::default()
            },
        ],
    );
    f(
        r#"
scrape_configs:
- job_name: foo
  relabel_configs:
  - source_labels: [__scheme__, __address__]
    separator: "://"
    target_label: __tmp_url
  - source_labels: [__tmp_url, __metrics_path__]
    separator: ""
    target_label: url
  - action: labeldrop
    regex: "job|__tmp_.+"
  - action: drop
    source_labels: [__address__]
    regex: "drop-.*"
  - action: keep
    source_labels: [__param_x]
    regex: keep_me
  - action: labelkeep
    regex: "__.*|url"
  - action: labelmap
    regex: "(url)"
    replacement: "prefix:${1}"
  - action: hashmod
    modulus: 123
    source_labels: [__address__]
    target_label: hash
  - action: replace
    source_labels: [__address__]
    target_label: foobar
    replacement: ""
  params:
    x: [keep_me]
  static_configs:
  - targets: ["foo.bar:1234", "drop-this-target"]
"#,
        &[ScrapeWork {
            scrape_url: "http://foo.bar:1234/metrics?x=keep_me".into(),
            scrape_interval: DEFAULT_SCRAPE_INTERVAL,
            scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
            max_scrape_size: max_scrape_size(),
            labels: Labels::from_map([
                ("hash", "82"),
                ("instance", "foo.bar:1234"),
                ("prefix:url", "http://foo.bar:1234/metrics"),
                ("url", "http://foo.bar:1234/metrics"),
            ]),
            job_name_original: "foo".into(),
            ..ScrapeWork::default()
        }],
    );
    f(
        r#"
scrape_configs:
- job_name: foo
  scheme: https
  relabel_configs:
  - action: replace
    source_labels: [non-existing-label]
    target_label: instance
    replacement: fake.addr
  - action: replace
    source_labels: [__address__]
    target_label: foobar
    regex: "missing-regex"
    replacement: aaabbb
  - action: replace
    source_labels: [__scheme__]
    target_label: job
  - action: replace
    source_labels: [__scheme__]
    target_label: __scheme__
    replacement: mailto
  - target_label: __metrics_path__
    replacement: /abc.de
  - target_label: __param_a
    replacement: b
  static_configs:
  - targets: ["foo.bar:1234"]
"#,
        &[ScrapeWork {
            scrape_url: "mailto://foo.bar:1234/abc.de?a=b".into(),
            scrape_interval: DEFAULT_SCRAPE_INTERVAL,
            scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
            max_scrape_size: max_scrape_size(),
            labels: Labels::from_map([("instance", "fake.addr"), ("job", "https")]),
            job_name_original: "foo".into(),
            ..ScrapeWork::default()
        }],
    );
    f(
        r#"
scrape_configs:
- job_name: foo
  scheme: https
  max_scrape_size: 1
  relabel_configs:
  - action: keep
    source_labels: [__address__]
    regex: "foo\\.bar:.*"
  - action: hashmod
    source_labels: [job]
    modulus: 4
    target_label: job
  - action: labeldrop
    regex: "non-matching-regex"
  - action: labelkeep
    regex: "job|__address__"
  - action: labeldrop
    regex: ""
  static_configs:
  - targets: ["foo.bar:1234", "xyz"]
"#,
        &[ScrapeWork {
            scrape_url: "http://foo.bar:1234/metrics".into(),
            scrape_interval: DEFAULT_SCRAPE_INTERVAL,
            scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
            max_scrape_size: 1,
            labels: Labels::from_map([("instance", "foo.bar:1234"), ("job", "3")]),
            job_name_original: "foo".into(),
            ..ScrapeWork::default()
        }],
    );
    f(
        r#"
scrape_configs:
- job_name: foo
  max_scrape_size: 8MiB
  metric_relabel_configs:
  - source_labels: [foo]
    target_label: abc
  static_configs:
  - targets: ["foo.bar:1234"]
"#,
        &[ScrapeWork {
            scrape_url: "http://foo.bar:1234/metrics".into(),
            scrape_interval: DEFAULT_SCRAPE_INTERVAL,
            scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
            max_scrape_size: 8 * 1024 * 1024,
            labels: Labels::from_map([("instance", "foo.bar:1234"), ("job", "foo")]),
            job_name_original: "foo".into(),
            ..ScrapeWork::default()
        }],
    );
    f(
        r#"
scrape_configs:
- job_name: foo
  max_scrape_size: 8MiB
  relabel_configs:
  - source_labels: [__address__]
    regex: foo1:.*
    target_label: __max_scrape_size__
    replacement: 2.5MiB
  - source_labels: [__address__]
    regex: foo2:.*
    target_label: __max_scrape_size__
    replacement: -1
  static_configs:
  - targets: ["foo1:1234", "foo2:1234", "foo3:1234"]
"#,
        &[
            ScrapeWork {
                scrape_url: "http://foo1:1234/metrics".into(),
                scrape_interval: DEFAULT_SCRAPE_INTERVAL,
                scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
                max_scrape_size: 5 * 512 * 1024,
                labels: Labels::from_map([("instance", "foo1:1234"), ("job", "foo")]),
                job_name_original: "foo".into(),
                ..ScrapeWork::default()
            },
            ScrapeWork {
                scrape_url: "http://foo2:1234/metrics".into(),
                scrape_interval: DEFAULT_SCRAPE_INTERVAL,
                scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
                max_scrape_size: 8 * 1024 * 1024,
                labels: Labels::from_map([("instance", "foo2:1234"), ("job", "foo")]),
                job_name_original: "foo".into(),
                ..ScrapeWork::default()
            },
            ScrapeWork {
                scrape_url: "http://foo3:1234/metrics".into(),
                scrape_interval: DEFAULT_SCRAPE_INTERVAL,
                scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
                max_scrape_size: 8 * 1024 * 1024,
                labels: Labels::from_map([("instance", "foo3:1234"), ("job", "foo")]),
                job_name_original: "foo".into(),
                ..ScrapeWork::default()
            },
        ],
    );
    f(
        r#"
scrape_configs:
- job_name: foo
  static_configs:
  - targets: ["foo.bar:1234"]
"#,
        &[ScrapeWork {
            scrape_url: "http://foo.bar:1234/metrics".into(),
            scrape_interval: DEFAULT_SCRAPE_INTERVAL,
            scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
            max_scrape_size: max_scrape_size(),
            labels: Labels::from_map([("instance", "foo.bar:1234"), ("job", "foo")]),
            job_name_original: "foo".into(),
            ..ScrapeWork::default()
        }],
    );
    f(
        r#"
scrape_configs:
- job_name: foo
  static_configs:
  - targets: ["foo.bar:1234"]
"#,
        &[ScrapeWork {
            scrape_url: "http://foo.bar:1234/metrics".into(),
            scrape_interval: DEFAULT_SCRAPE_INTERVAL,
            scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
            max_scrape_size: max_scrape_size(),
            labels: Labels::from_map([("instance", "foo.bar:1234"), ("job", "foo")]),
            job_name_original: "foo".into(),
            ..ScrapeWork::default()
        }],
    );
    f(
        r#"
global:
  external_labels:
    job: foobar
    foo: xx
    q: qwe
    __address__: aaasdf
    __param_a: jlfd
scrape_configs:
- job_name: aaa
  params:
    a: [b, xy]
  static_configs:
  - targets: ["a"]
    labels:
      foo: bar
      __param_a: c
      __address__: pp
      job: yyy
"#,
        &[ScrapeWork {
            scrape_url: "http://pp/metrics?a=c&a=xy".into(),
            scrape_interval: DEFAULT_SCRAPE_INTERVAL,
            scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
            max_scrape_size: max_scrape_size(),
            labels: Labels::from_map([("foo", "bar"), ("instance", "pp:80"), ("job", "yyy")]),
            external_labels: Some(Arc::new(Labels::from_map([
                ("__address__", "aaasdf"),
                ("__param_a", "jlfd"),
                ("foo", "xx"),
                ("job", "foobar"),
                ("q", "qwe"),
            ]))),
            job_name_original: "aaa".into(),
            ..ScrapeWork::default()
        }],
    );
    // Test different precedence levels for sample_limit:
    // - Job 'a' uses the global limit (100).
    // - Job 'b' overrides the global limit with its own job-level limit (200).
    // - Job 'c' uses relabeling to set the final limit via the __sample_limit__ label (500), overriding the job-level limit.
    f(
        r#"
global:
  sample_limit: 100
scrape_configs:
- job_name: a
  static_configs:
  - targets: ["foo.a:1234"]
- job_name: b
  sample_limit: 200
  static_configs:
  - targets: ["foo.b:1234"]
- job_name: c
  sample_limit: 100
  static_configs:
  - targets: ["foo.c:1234"]
  relabel_configs:
    - target_label: __sample_limit__
      replacement: 500
"#,
        &[
            ScrapeWork {
                scrape_url: "http://foo.a:1234/metrics".into(),
                scrape_interval: DEFAULT_SCRAPE_INTERVAL,
                scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
                max_scrape_size: max_scrape_size(),
                sample_limit: 100,
                labels: Labels::from_map([("instance", "foo.a:1234"), ("job", "a")]),
                job_name_original: "a".into(),
                ..ScrapeWork::default()
            },
            ScrapeWork {
                scrape_url: "http://foo.b:1234/metrics".into(),
                scrape_interval: DEFAULT_SCRAPE_INTERVAL,
                scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
                max_scrape_size: max_scrape_size(),
                sample_limit: 200,
                labels: Labels::from_map([("instance", "foo.b:1234"), ("job", "b")]),
                job_name_original: "b".into(),
                ..ScrapeWork::default()
            },
            ScrapeWork {
                scrape_url: "http://foo.c:1234/metrics".into(),
                scrape_interval: DEFAULT_SCRAPE_INTERVAL,
                scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
                max_scrape_size: max_scrape_size(),
                sample_limit: 500,
                labels: Labels::from_map([("instance", "foo.c:1234"), ("job", "c")]),
                job_name_original: "c".into(),
                ..ScrapeWork::default()
            },
        ],
    );
    f(
        r#"
scrape_configs:
  - job_name: 'snmp'
    sample_limit: 100
    disable_keepalive: true
    disable_compression: true
    headers:
    - "My-Auth: foo-Bar"
    proxy_headers:
    - "Foo: bar"
    scrape_align_interval: 1s
    scrape_offset: 0.5s
    static_configs:
      - targets:
        - 192.168.1.2  # SNMP device.
    metrics_path: /snmp
    params:
      module: [if_mib]
    relabel_configs:
      - source_labels: [__address__]
        target_label: __param_target
      - source_labels: [__param_target]
        target_label: instance
      - target_label: __address__
        replacement: 127.0.0.1:9116  # The SNMP exporter's real hostname:port.
      - target_label: __series_limit__
        replacement: 1234
      - target_label: __sample_limit__
        replacement: 5678
      - target_label: __label_limit__
        replacement: 42
      - target_label: __stream_parse__
        replacement: true
"#,
        &[ScrapeWork {
            scrape_url: "http://127.0.0.1:9116/snmp?module=if_mib&target=192.168.1.2".into(),
            scrape_interval: DEFAULT_SCRAPE_INTERVAL,
            scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
            max_scrape_size: max_scrape_size(),
            labels: Labels::from_map([("instance", "192.168.1.2"), ("job", "snmp")]),
            sample_limit: 5678,
            label_limit: 42,
            disable_keep_alive: true,
            disable_compression: true,
            stream_parse: true,
            scrape_align_interval: Duration::from_millis(1000),
            scrape_offset: Duration::from_millis(500),
            series_limit: 1234,
            job_name_original: "snmp".into(),
            ..ScrapeWork::default()
        }],
    );
    f(
        r#"
scrape_configs:
- job_name: path wo slash
  enable_compression: false
  static_configs:
  - targets: ["foo.bar:1234"]
  relabel_configs:
  - replacement: metricspath
    target_label: __metrics_path__
"#,
        &[ScrapeWork {
            scrape_url: "http://foo.bar:1234/metricspath".into(),
            scrape_interval: DEFAULT_SCRAPE_INTERVAL,
            scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
            max_scrape_size: max_scrape_size(),
            labels: Labels::from_map([("instance", "foo.bar:1234"), ("job", "path wo slash")]),
            disable_compression: true,
            job_name_original: "path wo slash".into(),
            ..ScrapeWork::default()
        }],
    );
    f(
        r#"
global:
  scrape_timeout: 1d
scrape_configs:
- job_name: foo
  scrape_interval: 1w
  scrape_align_interval: 1d
  scrape_offset: 2d
  no_stale_markers: true
  static_configs:
  - targets: ["foo.bar:1234"]
"#,
        &[ScrapeWork {
            scrape_url: "http://foo.bar:1234/metrics".into(),
            scrape_interval: Duration::from_millis(604800000),
            scrape_timeout: Duration::from_millis(86400000),
            scrape_align_interval: Duration::from_millis(86400000),
            scrape_offset: Duration::from_millis(172800000),
            max_scrape_size: max_scrape_size(),
            no_stale_markers: true,
            labels: Labels::from_map([("instance", "foo.bar:1234"), ("job", "foo")]),
            job_name_original: "foo".into(),
            ..ScrapeWork::default()
        }],
    );
    // The explicit zero overrides -promscrape.seriesLimitPerTarget.
    let _limit = SeriesLimitPerTargetOverride::set(1000);
    let sws = get_static_scrape_work(
        b"scrape_configs:\n- job_name: foo\n  static_configs:\n  - targets: [\"foo.bar:1234\"]\n",
        "non-existing-file",
    );
    assert_eq!(sws.unwrap()[0].series_limit, 1000, "the flag isn't used by default");
    f(
        r#"
scrape_configs:
- job_name: foo
  series_limit: 0
  static_configs:
  - targets: ["foo.bar:1234"]
"#,
        &[ScrapeWork {
            scrape_url: "http://foo.bar:1234/metrics".into(),
            scrape_interval: DEFAULT_SCRAPE_INTERVAL,
            scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
            max_scrape_size: max_scrape_size(),
            job_name_original: "foo".into(),
            labels: Labels::from_map([("instance", "foo.bar:1234"), ("job", "foo")]),
            series_limit: 0,
            ..ScrapeWork::default()
        }],
    );
}
