//! Generated from the table rows of `config_test.go`.

use esm_protocol::promutil::Labels;

use super::config::{
    DEFAULT_SCRAPE_INTERVAL, DEFAULT_SCRAPE_TIMEOUT, check_equal_scrape_works, file_sd_scrape_work,
    get_static_scrape_work, max_scrape_size, must_parse_relabel_configs,
};
use crate::ScrapeWork;

#[test]
fn get_file_sdscrape_work_success() {
    let f = |data: &str, expected: &[ScrapeWork]| {
        let sws = file_sd_scrape_work(data.as_bytes(), "non-existing-file").unwrap();
        check_equal_scrape_works(&sws, expected);
    };
    f(
        r#"
scrape_configs:
- job_name: foo
  static_configs:
  - targets: ["xxx"]
"#,
        &[],
    );
    f(
        r#"
scrape_configs:
- job_name: foo
  metrics_path: /abc/de
  file_sd_configs:
  - files: ["testdata/file_sd.json", "testdata/file_sd*.yml"]
"#,
        &[
            ScrapeWork {
                scrape_url: "http://host1/abc/de".into(),
                scrape_interval: DEFAULT_SCRAPE_INTERVAL,
                scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
                max_scrape_size: max_scrape_size(),
                labels: Labels::from_map([("instance", "host1:80"), ("job", "foo"), ("qwe", "rty")]),
                job_name_original: "foo".into(),
                ..ScrapeWork::default()
            },
            ScrapeWork {
                scrape_url: "http://host2/abc/de".into(),
                scrape_interval: DEFAULT_SCRAPE_INTERVAL,
                scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
                max_scrape_size: max_scrape_size(),
                labels: Labels::from_map([("instance", "host2:80"), ("job", "foo"), ("qwe", "rty")]),
                job_name_original: "foo".into(),
                ..ScrapeWork::default()
            },
            ScrapeWork {
                scrape_url: "http://localhost:9090/abc/de".into(),
                scrape_interval: DEFAULT_SCRAPE_INTERVAL,
                scrape_timeout: DEFAULT_SCRAPE_TIMEOUT,
                max_scrape_size: max_scrape_size(),
                labels: Labels::from_map([("instance", "localhost:9090"), ("job", "foo"), ("yml", "test")]),
                job_name_original: "foo".into(),
                ..ScrapeWork::default()
            },
        ],
    );
}

#[test]
fn get_static_scrape_work_success() {
    let f = |data: &str, expected: &[ScrapeWork]| {
        let sws = get_static_scrape_work(data.as_bytes(), "non-existing-file").unwrap();
        check_equal_scrape_works(&sws, expected);
    };
    f(r#""#, &[]);
    // Scrape config with missing modulus for action=hashmod in relabel_configs must be skipped
    f(
        r#"
scrape_configs:
- job_name: aa
  relabel_configs:
  - action: hashmod
    source_labels: [foo]
    target_label: bar
  static_configs:
  - targets: ["s"]
"#,
        &[],
    );
    // Scrape config with invalid action in relabel_configs must be skipped
    f(
        r#"
scrape_configs:
- job_name: aa
  relabel_configs:
  - action: foobar
  static_configs:
  - targets: ["s"]
"#,
        &[],
    );
    // Scrape config with missing source_labels for action=keep in relabel_configs must be skipped
    f(
        r#"
scrape_configs:
- job_name: aa
  relabel_configs:
  - action: keep
  static_configs:
  - targets: ["s"]
"#,
        &[],
    );
    // Scrape config with missing source_labels for action=drop in relabel_configs must be skipped
    f(
        r#"
scrape_configs:
- job_name: aa
  relabel_configs:
  - action: drop
  static_configs:
  - targets: ["s"]
"#,
        &[],
    );
    // Scrape config with missing source_labels for action=hashmod in relabel_configs must be skipped
    f(
        r#"
scrape_configs:
- job_name: aa
  relabel_configs:
  - action: hashmod
    target_label: bar
    modulus: 123
  static_configs:
  - targets: ["s"]
"#,
        &[],
    );
    // Scrape config with missing target for action=hashmod in relabel_configs must be skipped
    f(
        r#"
scrape_configs:
- job_name: aa
  relabel_configs:
  - action: hashmod
    source_labels: [foo]
    modulus: 123
  static_configs:
  - targets: ["s"]
"#,
        &[],
    );
    // Scrape config with invalid regex in relabel_configs must be skipped
    f(
        r#"
scrape_configs:
- job_name: aa
  relabel_configs:
  - regex: "("
    source_labels: [foo]
    target_label: bar
  static_configs:
  - targets: ["s"]
"#,
        &[],
    );
    // Scrape config with missing target_label for action=replace in relabel_configs must be skipped
    f(
        r#"
scrape_configs:
- job_name: aa
  relabel_configs:
  - action: replace
    source_labels: [foo]
  static_configs:
  - targets: ["s"]
"#,
        &[],
    );
    // Scrape config with both `authorization` and `bearer_token` set must be skipped
    f(
        r#"
scrape_configs:
- job_name: x
  authorization:
    credentials: foobar
  bearer_token: foo
  static_configs:
  - targets: ["a"]
"#,
        &[],
    );
    // Scrape config with both `bearer_token` and `bearer_token_file` set must be skipped
    f(
        r#"
scrape_configs:
- job_name: x
  bearer_token: foo
  bearer_token_file: bar
  static_configs:
  - targets: ["a"]
"#,
        &[],
    );
    // Scrape config with both `basic_auth` and `bearer_token` set must be skipped
    f(
        r#"
scrape_configs:
- job_name: x
  bearer_token: foo
  basic_auth:
    username: foo
    password: bar
  static_configs:
  - targets: ["a"]
"#,
        &[],
    );
    // Scrape config with both `authorization` and `basic_auth` set must be skipped
    f(
        r#"
scrape_configs:
- job_name: x
  authorization:
    credentials: foobar
  basic_auth:
    username: foobar
  static_configs:
  - targets: ["a"]
"#,
        &[],
    );
    // Scrape config with invalid scheme must be skipped
    f(
        r#"
scrape_configs:
- job_name: x
  scheme: asdf
  static_configs:
  - targets: ["foo"]
"#,
        &[],
    );
    // Scrape config with missing job_name must be skipped
    f(
        r#"
scrape_configs:
- static_configs:
  - targets: ["foo"]
"#,
        &[],
    );
    // Scrape configs that omit the password in basic_auth must be skipped.
    f(
        r#"
scrape_configs:
- job_name: x
  basic_auth:
    password: ""
  static_configs:
  - targets: ["a"]
"#,
        &[],
    );
    // Scrape config with both password and password_file set in `basic_auth` must be skipped
    f(
        r#"
scrape_configs:
- job_name: x
  basic_auth:
    username: foobar
    password: sss
    password_file: sdfdf
  static_configs:
  - targets: ["a"]
"#,
        &[],
    );
    // Scrape config with invalid ca_file must be properly parsed, since ca_file may become valid later
    f(
        r#"
scrape_configs:
- job_name: aa
  tls_config:
    ca_file: testdata/prometheus.yml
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
    // Scrape config with non-existing ca_file must be properly parsed, since the ca_file can become valid later
    f(
        r#"
scrape_configs:
- job_name: aa
  tls_config:
    ca_file: non/extising/file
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
    super::config_tables_more::static_scrape_work_rows(&f);
}

#[test]
fn static_config_with_global_relabel_configs() {
    let f = |data: &str, want: &[ScrapeWork]| {
        let got = get_static_scrape_work(data.as_bytes(), "non-existing-file").unwrap();
        assert_eq!(got.len(), want.len(), "unexpected number of ScrapeWork items");
        for (i, (got, want)) in got.iter().zip(want).enumerate() {
            assert_eq!(want.relabel_configs.to_string(), got.relabel_configs.to_string(), "relabel_config at {i}");
            assert_eq!(
                want.metric_relabel_configs.to_string(),
                got.metric_relabel_configs.to_string(),
                "metric_relabel_config at {i}"
            );
        }
    };
    f(
        r#"
global:
  relabel_configs:
  - target_label: job
    replacement: bar
scrape_configs:
- job_name: foo
  relabel_configs:
  - target_label: bar
    replacement: foo
  static_configs:
  - targets: ["foo.bar:1234"]
"#,
        &[ScrapeWork {
            job_name_original: "foo".into(),
            scrape_url: "foo.bar:1234".into(),
            relabel_configs: must_parse_relabel_configs(
                r#"
  - target_label: job
    replacement: bar
  - target_label: bar
    replacement: foo
          "#,
            ),
            ..ScrapeWork::default()
        }],
    );
    f(
        r#"
global:
  relabel_configs:
  - target_label: job
    replacement: prefix_${1}
    source_labels: [job]
    regex: (.+)
  metric_relabel_configs:
  - source_labels: [id]
    action: labeldrop
scrape_configs:
- job_name: foo
  relabel_configs:
  - target_label: bar
    replacement: foo
  static_configs:
  - targets: ["foo.bar:1234"]
- job_name: bar
  relabel_configs:
  - target_label: baz
    replacement: bar
  metric_relabel_configs:
  - source_labels: [mount_path]
    replacement: ${2}
    regex: '(\/.+)?\/(.+)'
    target_label: mount_path
  static_configs:
  - targets: ["baz.bar:1235"]
- job_name: baz
  static_configs:
  - targets: ["baz.bar:1235"]

"#,
        &[
            ScrapeWork {
                job_name_original: "foo".into(),
                scrape_url: "foo.bar:1234".into(),
                relabel_configs: must_parse_relabel_configs(
                    r#"
  - target_label: job
    replacement: prefix_${1}
    source_labels: [job]
    regex: (.+)
  - target_label: bar
    replacement: foo
          "#,
                ),
                metric_relabel_configs: must_parse_relabel_configs(
                    r#"
  - source_labels: [id]
    action: labeldrop
          "#,
                ),
                ..ScrapeWork::default()
            },
            ScrapeWork {
                job_name_original: "bar".into(),
                scrape_url: "baz.bar:1235".into(),
                relabel_configs: must_parse_relabel_configs(
                    r#"
  - target_label: job
    replacement: prefix_${1}
    source_labels: [job]
    regex: (.+)
  - target_label: baz
    replacement: bar
          "#,
                ),
                metric_relabel_configs: must_parse_relabel_configs(
                    r#"
  - source_labels: [id]
    action: labeldrop
  - source_labels: [mount_path]
    replacement: ${2}
    regex: '(\/.+)?\/(.+)'
    target_label: mount_path
          "#,
                ),
                ..ScrapeWork::default()
            },
            ScrapeWork {
                job_name_original: "baz".into(),
                scrape_url: "baz.bar:1235".into(),
                relabel_configs: must_parse_relabel_configs(
                    r#"
  - target_label: job
    replacement: prefix_${1}
    source_labels: [job]
    regex: (.+)
          "#,
                ),
                metric_relabel_configs: must_parse_relabel_configs(
                    r#"
  - source_labels: [id]
    action: labeldrop
"#,
                ),
                ..ScrapeWork::default()
            },
        ],
    );
}
