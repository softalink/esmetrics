//! Generated from the table rows of `scrapework_test.go`.
use std::time::Duration;

use esm_protocol::prompb::MetricType;
use esm_protocol::promutil::Labels;
use std::sync::Arc;

use super::config::must_parse_relabel_configs;
use super::scrapework::{ExpectedMetadata, add_row_no_relabeling, check_scrape};
use crate::ScrapeWork;

pub(super) fn scrape_internal_success(stream_parse: bool) {
    let f = |data: &str, cfg: ScrapeWork, expected: &str, metadata: ExpectedMetadata| {
        check_scrape(stream_parse, data, cfg, expected, metadata);
    };
    f(
        r#""#,
        ScrapeWork { stream_parse, scrape_timeout: Duration::from_secs(42), ..ScrapeWork::default() },
        r#"
		up 1 123
		scrape_samples_scraped 0 123
		scrape_response_size_bytes 0 123
		scrape_duration_seconds 0 123
		scrape_samples_post_metric_relabeling 0 123
		scrape_series_added 0 123
		scrape_timeout_seconds 42 123
	"#,
        &[],
    );
    f(
        r#"
		# HELP foo This is test metric.
		# TYPE foo gauge
		foo{bar="baz",empty_label=""} 34.45 3
		abc -2
	"#,
        ScrapeWork { stream_parse, scrape_timeout: Duration::from_secs(42), ..ScrapeWork::default() },
        r#"
		foo{bar="baz"} 34.45 123
		abc -2 123
		up 1 123
		scrape_samples_scraped 2 123
		scrape_response_size_bytes 104 123
		scrape_duration_seconds 0 123
		scrape_samples_post_metric_relabeling 2 123
		scrape_series_added 2 123
		scrape_timeout_seconds 42 123
	"#,
        &[(MetricType::GAUGE, "foo", "This is test metric.")],
    );
    f(
        r#"
		## HELP foo This is test metric.
		## TYPE foo gauge
		foo{bar="baz"} 34.45 3
		abc -2
	"#,
        ScrapeWork {
            stream_parse,
            scrape_timeout: Duration::from_secs(42),
            honor_timestamps: true,
            labels: Labels::from_map([("foo", "x")]),
            ..ScrapeWork::default()
        },
        r#"
		foo{bar="baz",foo="x"} 34.45 3
		abc{foo="x"} -2 123
		up{foo="x"} 1 123
		scrape_samples_scraped{foo="x"} 2 123
		scrape_response_size_bytes{foo="x"} 91 123
		scrape_duration_seconds{foo="x"} 0 123
		scrape_samples_post_metric_relabeling{foo="x"} 2 123
		scrape_series_added{foo="x"} 2 123
		scrape_timeout_seconds{foo="x"} 42 123
	"#,
        &[],
    );
    f(
        r#"
		foo{job="orig",bar="baz"} 34.45
		bar{y="2",job="aa",a="b",x="1"} -3e4 2345
	"#,
        ScrapeWork {
            stream_parse,
            scrape_timeout: Duration::from_secs(42),
            honor_labels: false,
            labels: Labels::from_map([("job", "override")]),
            ..ScrapeWork::default()
        },
        r#"
		foo{exported_job="orig",job="override",bar="baz"} 34.45 123
		bar{exported_job="aa",job="override",x="1",a="b",y="2"} -3e4 123
		up{job="override"} 1 123
		scrape_samples_scraped{job="override"} 2 123
		scrape_response_size_bytes{job="override"} 80 123
		scrape_duration_seconds{job="override"} 0 123
		scrape_samples_post_metric_relabeling{job="override"} 2 123
		scrape_series_added{job="override"} 2 123
		scrape_timeout_seconds{job="override"} 42 123
	"#,
        &[],
    );
    // Empty instance override. See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/453
    f(
        r#"
		no_instance{instance="",job="some_job",label="val1",test=""} 5555
		test_with_instance{instance="some_instance",job="some_job",label="val2",test=""} 1555
	"#,
        ScrapeWork {
            stream_parse,
            scrape_timeout: Duration::from_secs(42),
            honor_labels: true,
            labels: Labels::from_map([("instance", "foobar"), ("job", "xxx")]),
            ..ScrapeWork::default()
        },
        r#"
		no_instance{job="some_job",label="val1"} 5555 123
		test_with_instance{instance="some_instance",job="some_job",label="val2"} 1555 123
		up{instance="foobar",job="xxx"} 1 123
		scrape_samples_scraped{instance="foobar",job="xxx"} 2 123
		scrape_response_size_bytes{instance="foobar",job="xxx"} 158 123
		scrape_duration_seconds{instance="foobar",job="xxx"} 0 123
		scrape_samples_post_metric_relabeling{instance="foobar",job="xxx"} 2 123
		scrape_series_added{instance="foobar",job="xxx"} 2 123
		scrape_timeout_seconds{instance="foobar",job="xxx"} 42 123
	"#,
        &[],
    );
    f(
        r#"
		no_instance{instance="",job="some_job",label="val1",test=""} 5555
		test_with_instance{instance="some_instance",job="some_job",label="val2",test=""} 1555
	"#,
        ScrapeWork {
            stream_parse,
            scrape_timeout: Duration::from_secs(42),
            honor_labels: false,
            labels: Labels::from_map([("instance", "foobar"), ("job", "xxx")]),
            ..ScrapeWork::default()
        },
        r#"
		no_instance{exported_job="some_job",instance="foobar",job="xxx",label="val1"} 5555 123
		test_with_instance{exported_instance="some_instance",exported_job="some_job",instance="foobar",job="xxx",label="val2"} 1555 123
		up{instance="foobar",job="xxx"} 1 123
		scrape_samples_scraped{instance="foobar",job="xxx"} 2 123
		scrape_response_size_bytes{instance="foobar",job="xxx"} 158 123
		scrape_duration_seconds{instance="foobar",job="xxx"} 0 123
		scrape_samples_post_metric_relabeling{instance="foobar",job="xxx"} 2 123
		scrape_series_added{instance="foobar",job="xxx"} 2 123
		scrape_timeout_seconds{instance="foobar",job="xxx"} 42 123
	"#,
        &[],
    );
    f(
        r#"
		# HELP foo This is test metric.
		# TYPE foo counter
		foo{job="orig",bar="baz"} 34.45

		# HELP bar This is another test metric.
		# TYPE bar gauge
		bar{job="aa",a="b"} -3e4 2345
	"#,
        ScrapeWork {
            stream_parse,
            scrape_timeout: Duration::from_secs(42),
            honor_labels: true,
            labels: Labels::from_map([("job", "override")]),
            ..ScrapeWork::default()
        },
        r#"
		foo{job="orig",bar="baz"} 34.45 123
		bar{job="aa",a="b"} -3e4 123
		up{job="override"} 1 123
		scrape_samples_scraped{job="override"} 2 123
		scrape_response_size_bytes{job="override"} 185 123
		scrape_duration_seconds{job="override"} 0 123
		scrape_samples_post_metric_relabeling{job="override"} 2 123
		scrape_series_added{job="override"} 2 123
		scrape_timeout_seconds{job="override"} 42 123
	"#,
        &[
            (MetricType::COUNTER, "foo", "This is test metric."),
            (MetricType::GAUGE, "bar", "This is another test metric."),
        ],
    );
    f(
        r#"
		foo{bar="baz"} 34.44
		bar{a="b",c="d"} -3e4
	"#,
        ScrapeWork {
            stream_parse,
            scrape_timeout: Duration::from_secs(42),
            honor_labels: true,
            labels: Labels::from_map([("job", "xx"), ("__address__", "foo.com")]),
            metric_relabel_configs: must_parse_relabel_configs(
                r#"
- action: replace
  source_labels: ["__address__", "job"]
  separator: "/"
  target_label: "instance"
- action: labeldrop
  regex: c
"#,
            ),
            ..ScrapeWork::default()
        },
        r#"
		foo{bar="baz",job="xx",instance="foo.com/xx"} 34.44 123
		bar{a="b",job="xx",instance="foo.com/xx"} -3e4 123
		up{job="xx"} 1 123
		scrape_samples_scraped{job="xx"} 2 123
		scrape_response_size_bytes{job="xx"} 49 123
		scrape_duration_seconds{job="xx"} 0 123
		scrape_samples_post_metric_relabeling{job="xx"} 2 123
		scrape_series_added{job="xx"} 2 123
		scrape_timeout_seconds{job="xx"} 42 123
	"#,
        &[],
    );
    f(
        r#"
		foo{bar="baz"} 34.44
		bar{a="b",c="d",} -3e4
		dropme{foo="bar"} 334
		dropme{xxx="yy",ss="dsf"} 843
	"#,
        ScrapeWork {
            stream_parse,
            scrape_timeout: Duration::from_secs(42),
            honor_labels: true,
            labels: Labels::from_map([("job", "xx"), ("instance", "foo.com")]),
            metric_relabel_configs: must_parse_relabel_configs(
                r#"
- action: drop
  separator: ""
  source_labels: [a, c]
  regex: "^bd$"
- action: drop
  source_labels: [__name__]
  regex: "dropme|up"
"#,
            ),
            ..ScrapeWork::default()
        },
        r#"
		foo{bar="baz",job="xx",instance="foo.com"} 34.44 123
		up{job="xx",instance="foo.com"} 1 123
		scrape_samples_scraped{job="xx",instance="foo.com"} 4 123
		scrape_response_size_bytes{job="xx",instance="foo.com"} 106 123
		scrape_duration_seconds{job="xx",instance="foo.com"} 0 123
		scrape_samples_post_metric_relabeling{job="xx",instance="foo.com"} 1 123
		scrape_series_added{job="xx",instance="foo.com"} 4 123
		scrape_timeout_seconds{job="xx",instance="foo.com"} 42 123
	"#,
        &[],
    );
    // Scrape metrics with names clashing with auto metrics
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/3406
    f(
        r#"
		up{bar="baz"} 34.44
		bar{a="b",c="d"} -3e4
		scrape_series_added 3.435
	"#,
        ScrapeWork { stream_parse, scrape_timeout: Duration::from_secs(42), ..ScrapeWork::default() },
        r#"
		up{bar="baz"} 34.44 123
		bar{a="b",c="d"} -3e4 123
		exported_scrape_series_added 3.435 123
		up 1 123
		scrape_duration_seconds 0 123
		scrape_response_size_bytes 76 123
		scrape_samples_scraped 3 123
		scrape_samples_post_metric_relabeling 3 123
		scrape_timeout_seconds 42 123
		scrape_series_added 3 123
	"#,
        &[],
    );
    f(
        r#"
		up{bar="baz"} 34.44
		bar{a="b",c="d"} -3e4
		scrape_series_added 3.435
	"#,
        ScrapeWork {
            stream_parse,
            scrape_timeout: Duration::from_secs(42),
            honor_labels: true,
            ..ScrapeWork::default()
        },
        r#"
		up{bar="baz"} 34.44 123
		bar{a="b",c="d"} -3e4 123
		scrape_series_added 3.435 123
		up 1 123
		scrape_samples_scraped 3 123
		scrape_response_size_bytes 76 123
		scrape_duration_seconds 0 123
		scrape_samples_post_metric_relabeling 3 123
		scrape_series_added 3 123
		scrape_timeout_seconds 42 123
	"#,
        &[],
    );
    // Scrape success with the given SampleLimit.
    f(
        r#"
		foo{bar="baz"} 34.44
		bar{a="b",c="d"} -3e4
	"#,
        ScrapeWork { stream_parse, scrape_timeout: Duration::from_secs(42), sample_limit: 2, ..ScrapeWork::default() },
        r#"
		foo{bar="baz"} 34.44 123
		bar{a="b",c="d"} -3e4 123
		up 1 123
		scrape_samples_limit 2 123
		scrape_response_size_bytes 49 123
		scrape_samples_scraped 2 123
		scrape_duration_seconds 0 123
		scrape_samples_post_metric_relabeling 2 123
		scrape_series_added 2 123
		scrape_timeout_seconds 42 123
	"#,
        &[],
    );
    // Scrape failure because of the exceeded SampleLimit
    f(
        r#"
		foo{bar="baz"} 34.44
		bar{a="b",c="d"} -3e4
	"#,
        ScrapeWork {
            stream_parse,
            scrape_timeout: Duration::from_secs(42),
            honor_labels: true,
            sample_limit: 1,
            series_limit: 123,
            ..ScrapeWork::default()
        },
        r#"
		up 0 123
		scrape_samples_scraped 2 123
		scrape_response_size_bytes 0 123
		scrape_duration_seconds 0 123
		scrape_samples_post_metric_relabeling 2 123
		scrape_samples_limit 1 123
		scrape_series_added 0 123
		scrape_series_current 0 123
		scrape_series_limit 123 123
		scrape_series_limit_samples_dropped 0 123
		scrape_timeout_seconds 42 123
	"#,
        &[],
    );
    // Scrape failure because of the exceeded LabelLimit
    f(
        r#"
		foo{bar="baz"} 34.44
		bar{a="b",c="d",e="f"} -3e4
	"#,
        ScrapeWork {
            stream_parse,
            scrape_timeout: Duration::from_secs(42),
            honor_labels: true,
            label_limit: 2,
            ..ScrapeWork::default()
        },
        r#"
		up 0 123
		scrape_samples_scraped 2 123
		scrape_response_size_bytes 0 123
		scrape_duration_seconds 0 123
		scrape_samples_post_metric_relabeling 0 123
		scrape_series_added 0 123
		scrape_timeout_seconds 42 123
		scrape_labels_limit 2 123
	"#,
        &[],
    );
    // Scrape success with the given SeriesLimit.
    f(
        r#"
		foo{bar="baz"} 34.44
		bar{a="b",c="d"} -3e4
	"#,
        ScrapeWork {
            stream_parse,
            scrape_timeout: Duration::from_secs(42),
            series_limit: 123,
            ..ScrapeWork::default()
        },
        r#"
		foo{bar="baz"} 34.44 123
		bar{a="b",c="d"} -3e4 123
		up 1 123
		scrape_samples_scraped 2 123
		scrape_response_size_bytes 49 123
		scrape_duration_seconds 0 123
		scrape_samples_post_metric_relabeling 2 123
		scrape_series_added 2 123
		scrape_series_current 2 123
		scrape_series_limit 123 123
		scrape_series_limit_samples_dropped 0 123
		scrape_timeout_seconds 42 123
	"#,
        &[],
    );
    // Exceed SeriesLimit.
    f(
        r#"
		foo{bar="baz"} 34.44
		bar{a="b",c="d"} -3e4
	"#,
        ScrapeWork { stream_parse, scrape_timeout: Duration::from_secs(42), series_limit: 1, ..ScrapeWork::default() },
        r#"
		foo{bar="baz"} 34.44 123
		up 1 123
		scrape_samples_scraped 2 123
		scrape_response_size_bytes 49 123
		scrape_duration_seconds 0 123
		scrape_samples_post_metric_relabeling 2 123
		scrape_series_added 2 123
		scrape_series_current 1 123
		scrape_series_limit 1 123
		scrape_series_limit_samples_dropped 1 123
		scrape_timeout_seconds 42 123
	"#,
        &[],
    );
}

#[test]
fn write_request_ctx_add_row_no_relabeling() {
    let f = add_row_no_relabeling;
    // HonorLabels=false, empty Labels and ExternalLabels
    f(r#"metric 0 123"#, ScrapeWork { honor_labels: false, ..ScrapeWork::default() }, r#"metric 0 123"#);
    f(r#"metric{a="f"} 0 123"#, ScrapeWork { honor_labels: false, ..ScrapeWork::default() }, r#"metric{a="f"} 0 123"#);
    // HonorLabels=true, empty Labels and ExternalLabels
    f(r#"metric 0 123"#, ScrapeWork { honor_labels: true, ..ScrapeWork::default() }, r#"metric 0 123"#);
    f(r#"metric{a="f"} 0 123"#, ScrapeWork { honor_labels: true, ..ScrapeWork::default() }, r#"metric{a="f"} 0 123"#);
    // HonorLabels=false, non-empty Labels
    f(
        r#"metric 0 123"#,
        ScrapeWork { labels: Labels::from_map([("a", "f")]), honor_labels: false, ..ScrapeWork::default() },
        r#"metric{a="f"} 0 123"#,
    );
    f(
        r#"metric{foo="bar"} 0 123"#,
        ScrapeWork { labels: Labels::from_map([("a", "f")]), honor_labels: false, ..ScrapeWork::default() },
        r#"metric{a="f",foo="bar"} 0 123"#,
    );
    // HonorLabels=true, non-empty Labels
    f(
        r#"metric 0 123"#,
        ScrapeWork { labels: Labels::from_map([("a", "f")]), honor_labels: true, ..ScrapeWork::default() },
        r#"metric{a="f"} 0 123"#,
    );
    f(
        r#"metric{foo="bar"} 0 123"#,
        ScrapeWork { labels: Labels::from_map([("a", "f")]), honor_labels: true, ..ScrapeWork::default() },
        r#"metric{a="f",foo="bar"} 0 123"#,
    );
    // HonorLabels=false, non-empty ExternalLabels
    f(
        r#"metric 0 123"#,
        ScrapeWork {
            external_labels: Some(Arc::new(Labels::from_map([("a", "f")]))),
            honor_labels: false,
            ..ScrapeWork::default()
        },
        r#"metric{a="f"} 0 123"#,
    );
    f(
        r#"metric{foo="bar"} 0 123"#,
        ScrapeWork {
            external_labels: Some(Arc::new(Labels::from_map([("a", "f")]))),
            honor_labels: false,
            ..ScrapeWork::default()
        },
        r#"metric{a="f",foo="bar"} 0 123"#,
    );
    // HonorLabels=true, non-empty ExternalLabels
    f(
        r#"metric 0 123"#,
        ScrapeWork {
            external_labels: Some(Arc::new(Labels::from_map([("a", "f")]))),
            honor_labels: true,
            ..ScrapeWork::default()
        },
        r#"metric{a="f"} 0 123"#,
    );
    f(
        r#"metric{foo="bar"} 0 123"#,
        ScrapeWork {
            external_labels: Some(Arc::new(Labels::from_map([("a", "f")]))),
            honor_labels: true,
            ..ScrapeWork::default()
        },
        r#"metric{a="f",foo="bar"} 0 123"#,
    );
    // HonorLabels=false, non-empty Labels and ExternalLabels
    f(
        r#"metric 0 123"#,
        ScrapeWork {
            labels: Labels::from_map([("x", "y")]),
            external_labels: Some(Arc::new(Labels::from_map([("a", "f")]))),
            honor_labels: false,
            ..ScrapeWork::default()
        },
        r#"metric{a="f",x="y"} 0 123"#,
    );
    f(
        r#"metric{foo="bar"} 0 123"#,
        ScrapeWork {
            labels: Labels::from_map([("x", "y")]),
            external_labels: Some(Arc::new(Labels::from_map([("a", "f")]))),
            honor_labels: false,
            ..ScrapeWork::default()
        },
        r#"metric{a="f",foo="bar",x="y"} 0 123"#,
    );
    // HonorLabels=true, non-empty Labels and ExternalLabels
    f(
        r#"metric 0 123"#,
        ScrapeWork {
            labels: Labels::from_map([("x", "y")]),
            external_labels: Some(Arc::new(Labels::from_map([("a", "f")]))),
            honor_labels: true,
            ..ScrapeWork::default()
        },
        r#"metric{a="f",x="y"} 0 123"#,
    );
    f(
        r#"metric{foo="bar"} 0 123"#,
        ScrapeWork {
            labels: Labels::from_map([("x", "y")]),
            external_labels: Some(Arc::new(Labels::from_map([("a", "f")]))),
            honor_labels: true,
            ..ScrapeWork::default()
        },
        r#"metric{a="f",foo="bar",x="y"} 0 123"#,
    );
    // HonorLabels=false, clashing Labels and metric label
    f(
        r#"metric{a="b"} 0 123"#,
        ScrapeWork { labels: Labels::from_map([("a", "f")]), honor_labels: false, ..ScrapeWork::default() },
        r#"metric{a="f",exported_a="b"} 0 123"#,
    );
    // HonorLabels=true, clashing Labels and metric label
    f(
        r#"metric{a="b"} 0 123"#,
        ScrapeWork { labels: Labels::from_map([("a", "f")]), honor_labels: true, ..ScrapeWork::default() },
        r#"metric{a="b"} 0 123"#,
    );
    // HonorLabels=false, clashing ExternalLabels and metric label
    f(
        r#"metric{a="b"} 0 123"#,
        ScrapeWork {
            external_labels: Some(Arc::new(Labels::from_map([("a", "f")]))),
            honor_labels: false,
            ..ScrapeWork::default()
        },
        r#"metric{a="f",exported_a="b"} 0 123"#,
    );
    // HonorLabels=true, clashing ExternalLabels and metric label
    f(
        r#"metric{a="b"} 0 123"#,
        ScrapeWork {
            external_labels: Some(Arc::new(Labels::from_map([("a", "f")]))),
            honor_labels: true,
            ..ScrapeWork::default()
        },
        r#"metric{a="b"} 0 123"#,
    );
    // HonorLabels=false, clashing Labels and ExternalLAbels
    f(
        r#"metric 0 123"#,
        ScrapeWork {
            labels: Labels::from_map([("a", "e")]),
            external_labels: Some(Arc::new(Labels::from_map([("a", "f")]))),
            honor_labels: false,
            ..ScrapeWork::default()
        },
        r#"metric{a="f",exported_a="e"} 0 123"#,
    );
    f(
        r#"metric{foo="bar"} 0 123"#,
        ScrapeWork {
            labels: Labels::from_map([("a", "e")]),
            external_labels: Some(Arc::new(Labels::from_map([("a", "f")]))),
            honor_labels: false,
            ..ScrapeWork::default()
        },
        r#"metric{a="f",foo="bar",exported_a="e"} 0 123"#,
    );
    // HonorLabels=true, clashing Labels and ExternalLAbels
    f(
        r#"metric 0 123"#,
        ScrapeWork {
            labels: Labels::from_map([("a", "e")]),
            external_labels: Some(Arc::new(Labels::from_map([("a", "f")]))),
            honor_labels: true,
            ..ScrapeWork::default()
        },
        r#"metric{a="e"} 0 123"#,
    );
    f(
        r#"metric{foo="bar"} 0 123"#,
        ScrapeWork {
            labels: Labels::from_map([("a", "e")]),
            external_labels: Some(Arc::new(Labels::from_map([("a", "f")]))),
            honor_labels: true,
            ..ScrapeWork::default()
        },
        r#"metric{a="e",foo="bar"} 0 123"#,
    );
}
