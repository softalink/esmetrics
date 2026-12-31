use std::collections::BTreeMap;
use std::sync::Arc;

use esm_protocol::promrelabel::ParsedConfigs;
use esm_protocol::promutil::Labels;

use crate::ScrapeWork;
use crate::scrapework::ScrapeWorker;
use crate::targetstatus::{CompressedLabels, DropReason, DroppedTargets, TargetStatus, TargetStatusMap, size_string};

fn worker(job: &str, original: &[(&str, &str)]) -> Arc<ScrapeWorker> {
    let mut original = Labels::from_map(original.iter().copied());
    let cfg = ScrapeWork {
        job_name_original: job.into(),
        original_labels: Some(Arc::new(CompressedLabels::new(&mut original))),
        ..ScrapeWork::default()
    };
    ScrapeWorker::new(Arc::new(cfg), "test", Box::new(|_| Ok(false)), Arc::new(|_, _| {}))
}

#[test]
fn write_active_targets_json() {
    let tsm = TargetStatusMap::default();
    tsm.register(&worker("foo", &[("__address__", "host1:80")]));
    tsm.register(&worker("bar", &[("__address__", "host2:80")]));

    type Target = (String, BTreeMap<String, String>);
    let f = |scrape_pool: &str, expected: &[(&str, &str)]| {
        let mut out = String::new();
        tsm.write_active_targets_json(&mut out, scrape_pool);
        let got: serde_json::Value = serde_json::from_str(&out).unwrap();
        let got: Vec<Target> = got
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                let labels = serde_json::from_value(t["discoveredLabels"].clone()).unwrap();
                (t["scrapePool"].as_str().unwrap().to_owned(), labels)
            })
            .collect();
        let expected: Vec<Target> = expected
            .iter()
            .map(|(pool, address)| {
                ((*pool).to_owned(), BTreeMap::from([("__address__".to_owned(), (*address).to_owned())]))
            })
            .collect();
        assert_eq!(got, expected);
    };

    f("", &[("foo", "host1:80"), ("bar", "host2:80")]);
    f("foo", &[("foo", "host1:80")]);
    f("bar", &[("bar", "host2:80")]);
    f("unknown", &[]);
}

#[test]
fn register_dropped_targets() {
    let f = |to_register: &[&str], want_total: usize| {
        let dt = DroppedTargets::default();
        let rules = Arc::new(ParsedConfigs::default());
        for labels in to_register {
            let original = Arc::new(CompressedLabels::new(&mut Labels::must_from_string(labels)));
            dt.register(Some(original), &rules, DropReason::Relabeling, Vec::new());
        }
        assert_eq!(dt.total_targets(), want_total, "{to_register:?}");
    };

    // duplicate annotations
    f(
        &[
            r#"{up="1",__meta_kubernetes_endpoints_annotation_updated="123"}"#,
            r#"{up="1",__meta_kubernetes_endpoints_annotation_updated="125"}"#,
            r#"{up="1",__meta_docker_annotation_some="5"}"#,
        ],
        2,
    );
    // collision with missing annotation
    f(
        &[
            r#"{up="1",pod="vmagent-0"}"#,
            r#"{up="1",pod="vmagent-0",__meta_kubernetes_endpoints_annotation_updated="125"}"#,
            r#"{up="1",__meta_docker_annotation_some="5"}"#,
        ],
        2,
    );
}

#[test]
fn target_status_get_size_from_last_scrape_round_up() {
    // the formula is: (N + 1023) / 1024, to avoid using `math` and doing type conversion.
    let f = |n: usize, expected: &str| {
        let mut ts = TargetStatus::new(worker("foo", &[]));
        ts.scrape_response_size = n;
        assert_eq!(ts.size_from_last_scrape(), expected);
        assert_eq!(size_string(n), expected);
    };

    f(0, "never scraped");
    f(1, "1B");
    f(1023, "1023B");
    f(1024, "1KiB");
    f(1025, "2KiB");
    f(1024 * 1024, "1024KiB");
    f(1024 * 1024 + 1, "1025KiB");
    f(1024 * 1024 + 1023, "1025KiB");

    f(1024 * 1024 * 1024, "1048576KiB");
}
