//! The rendered status pages.
use std::sync::Arc;

use vm_protocol::promrelabel::ParsedConfigs;
use vm_protocol::promutil::Labels;

use super::handlers::{JobTargets, RequestFilter, TargetsStatus};
use super::{CompressedLabels, DropReason, TargetStatus, TargetStatusMap, dropped_targets, html};
use crate::ScrapeWork;
use crate::scrapework::ScrapeWorker;

fn worker(address: &str) -> Arc<ScrapeWorker> {
    let mut original = Labels::from_map([("__address__", address), ("job", "pages")]);
    let cfg = ScrapeWork {
        scrape_url: format!("http://{address}/metrics"),
        job_name_original: "pages".into(),
        original_labels: Some(Arc::new(CompressedLabels::new(&mut original))),
        labels: Labels::from_map([("instance", address), ("job", "pages")]),
        ..ScrapeWork::default()
    };
    ScrapeWorker::new(Arc::new(cfg), "test", Box::new(|_| Ok(false)), Arc::new(|_, _| {}))
}

fn state(has_original_labels: bool) -> TargetsStatus {
    let mut up = TargetStatus::new(worker("up:1"));
    up.up = true;
    let mut down = TargetStatus::new(worker("down:1"));
    down.scrapes_total = 3;
    down.scrapes_failed = 2;
    down.scrape_duration_msecs = 7;
    down.scrape_response_size = 10;
    down.samples_scraped = 1;
    down.err = Some("<boom>".into());
    TargetsStatus {
        has_original_labels,
        jobs: vec![JobTargets { job_name: "pages".into(), up_count: 1, targets_total: 2, targets: vec![down, up] }],
        empty_jobs: vec!["idle".into()],
        err: Some(anyhow::anyhow!("bad <filter>")),
    }
}

#[test]
fn pages_contain_every_literal_of_the_go_template() {
    let mut original = Labels::from_map([("__address__", "sharded:1"), ("job", "pages")]);
    let original = Some(Arc::new(CompressedLabels::new(&mut original)));
    dropped_targets().register(original, &Arc::new(ParsedConfigs::default()), DropReason::Sharding, vec![1, 2]);

    let mut pages = String::new();
    for unhealthy in [false, true] {
        let filter = RequestFilter {
            show_only_unhealthy: unhealthy,
            endpoint_search: if unhealthy { "a\"b".into() } else { String::new() },
            ..RequestFilter::default()
        };
        for has_original_labels in [false, true] {
            pages.push_str(&html::targets_response(&state(has_original_labels), &filter));
            pages.push_str(&html::service_discovery_response(&state(has_original_labels), &filter));
        }
    }
    html::incomplete_list_warning(&mut pages, 2, 1);
    html::exists_at(&mut pages, &[1, 2], "http://vmagent-%d:8429/targets");
    for literal in include_str!("../../testdata/targetstatus_html_literals.txt").lines() {
        assert!(pages.contains(literal), "missing {literal:?}");
    }
    for part in [
        "&lt;boom&gt;",
        "bad &lt;filter&gt;",
        "value=\"a&quot;b\"",
        "instance=&quot;up:1&quot;",
        "DROPPED (sharding)",
        "http://vmagent-2:8429/targets",
        "idle (0/0 up)",
    ] {
        assert!(pages.contains(part), "missing {part:?}");
    }
}

#[test]
fn plain_text_page() {
    let mut tsr = state(true);
    tsr.err = None;
    let got = html::targets_response_plain(&tsr, &RequestFilter::default());
    let want = "job=pages (1/2 up)\n\
        \tstate=down, endpoint=http://down:1/metrics, labels={instance=\"down:1\",job=\"pages\"}, \
        scrapes_total=3, scrapes_failed=2, last_scrape=never scraped, scrape_duration=7ms, \
        scrape_response_size=10B, samples_scraped=1, error=<boom>\n\
        \tstate=up, endpoint=http://up:1/metrics, labels={instance=\"up:1\",job=\"pages\"}, \
        scrapes_total=0, scrapes_failed=0, last_scrape=never scraped, scrape_duration=0ms, \
        scrape_response_size=never scraped, samples_scraped=0, error=\n\
        job=idle (0/0 up)\n";
    assert_eq!(got, want);
}

#[test]
fn api_target_object() {
    let tsm = TargetStatusMap::default();
    let sw = worker("api:1");
    tsm.register(&sw);
    tsm.update(&sw, false, 0, 1500, 0, 4, Some("oops".into()));
    let mut got = String::new();
    tsm.write_active_targets_json(&mut got, "");
    let (head, tail) = got.split_once(",\"lastScrape\":\"").unwrap();
    assert_eq!(
        head,
        "[{\"discoveredLabels\":{\"__address__\":\"api:1\",\"job\":\"pages\"},\
         \"labels\":{\"instance\":\"api:1\",\"job\":\"pages\"},\"scrapePool\":\"pages\",\
         \"scrapeUrl\":\"http://api:1/metrics\",\"lastError\":\"oops\""
    );
    // The time is shown in the local zone.
    let (time, tail) = tail.split_once('"').unwrap();
    assert!(time.starts_with("19"), "{time}");
    assert_eq!(tail, ",\"lastScrapeDuration\":1.5,\"lastSamplesScraped\":4,\"health\":\"down\"}]");
}
