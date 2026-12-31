//! The rendered status pages.
use std::sync::Arc;

use esm_http::httpserver::{Request, ResponseWriter};

use esm_protocol::promrelabel::ParsedConfigs;
use esm_protocol::promutil::Labels;

use super::handlers::{JobTargets, RequestFilter, TargetsStatus};
use super::{CompressedLabels, DropReason, TargetStatus, TargetStatusMap, dropped_targets, html};
use crate::ScrapeWork;
use crate::scrapework::ScrapeWorker;

fn worker(address: &str) -> Arc<ScrapeWorker> {
    worker_with(address, format!("http://{address}/metrics"))
}

fn worker_of_url(scrape_url: &str) -> Arc<ScrapeWorker> {
    worker_with("url:1", scrape_url.to_owned())
}

fn worker_with(address: &str, scrape_url: String) -> Arc<ScrapeWorker> {
    let mut original = Labels::from_map([("__address__", address), ("job", "pages")]);
    let cfg = ScrapeWork {
        scrape_url,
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
        // The link to another shard has `rel`, unlike Go's.
        let literal = match literal {
            r#"" target="_blank">shard-"# => r#"" target="_blank" rel="noopener noreferrer">shard-"#,
            other => other,
        };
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

const HOSTILE: [&str; 3] = ["');alert(1)//", "\"><script>alert(1)</script>", "\\';alert(1)//&x=<"];

/// The values of all the `onclick` attributes.
fn onclicks(page: &str) -> Vec<&str> {
    page.split("onclick=\"").skip(1).map(|s| s.split('"').next().unwrap()).collect()
}

#[test]
fn hostile_filters_and_texts_stay_inert() {
    for value in HOSTILE {
        let filter =
            RequestFilter { endpoint_search: value.into(), label_search: value.into(), ..RequestFilter::default() };
        let mut tsr = state(true);
        tsr.jobs[0].job_name = value.into();
        tsr.jobs[0].targets[0].err = Some(value.into());
        tsr.empty_jobs = vec![value.into()];
        tsr.err = Some(anyhow::anyhow!(value));
        for page in [html::targets_response(&tsr, &filter), html::service_discovery_response(&tsr, &filter)] {
            assert!(!page.contains("');alert") && !page.contains("<script>alert"), "{page}");
            // The browser decodes the entities of an attribute before it runs the script.
            for script in onclicks(&page) {
                assert!(!script.contains("alert(1)") || !script.contains("&#39;);"), "{script}");
                assert!(!script.contains("&#39;);") && !script.contains('<'), "{script}");
            }
            let encoded = format!("endpoint_search={}&amp;", esm_http::url::query_escape(value));
            assert!(page.contains(&encoded), "{encoded}: {page}");
        }
    }
}

#[test]
fn only_http_endpoints_are_links() {
    let endpoint_cell = |scrape_url: &str| {
        let mut tsr = state(true);
        tsr.jobs[0].targets = vec![TargetStatus::new(worker_of_url(scrape_url))];
        html::targets_response(&tsr, &RequestFilter::default())
    };
    for url in ["http://h:1/metrics", "https://h:1/metrics"] {
        let page = endpoint_cell(url);
        let link = format!("<a href=\"{url}\" target=\"_blank\" rel=\"noopener noreferrer\">{url}</a>");
        assert!(page.contains(&link), "{page}");
    }
    for url in ["javascript://%0aalert(1)", "data:text/html,<x>"] {
        let page = endpoint_cell(url);
        assert!(!page.contains("href=\"javascript") && !page.contains("href=\"data:"), "{page}");
        assert!(page.contains(&format!("<td class=\"endpoint\">{}", html::esc(url))), "{page}");
    }
    let mut cell = String::new();
    html::exists_at(&mut cell, &[1], "javascript:alert(%d)");
    assert!(!cell.contains("href="), "{cell}");
}

#[test]
fn shard_links_are_local_paths_or_web_urls() {
    let cell = |template: &str| {
        let mut o = String::new();
        html::exists_at(&mut o, &[1], template);
        o
    };
    for template in ["http://vmagent-%d/targets", "/vmagent-%d/targets", "vmagent-%d/targets", "../%d?a=b:c"] {
        let url = template.replace("%d", "1");
        let link = format!("<a href=\"{url}\" target=\"_blank\" rel=\"noopener noreferrer\">shard-1</a>");
        assert!(cell(template).contains(&link), "{template}: {}", cell(template));
    }
    for template in [
        "javascript:alert(%d)",
        "vmagent-%d:8429/targets",
        "//evil-%d/x",
        "/\\evil-%d/x",
        "\\\\evil-%d/x",
        " //evil-%d",
        "/\t/evil-%d",
        "java\nscript:alert(%d)",
    ] {
        assert!(!cell(template).contains("href="), "{template:?}: {}", cell(template));
    }
}

#[test]
fn target_responses_are_not_sniffed() {
    let sw = worker("sniff:1");
    let tsm = super::tsm_global();
    tsm.register(&sw);
    let id = sw.config().original_labels.as_ref().unwrap().target_id.clone();
    let mut r = Request::new("GET", &format!("/target_response?id={id}")).unwrap();
    let mut w = ResponseWriter::recorder();
    let res = super::handlers::write_target_response(&mut w, &mut r);
    tsm.unregister(&sw);
    res.unwrap();
    assert_eq!(w.headers().value("X-Content-Type-Options"), "nosniff");
}
