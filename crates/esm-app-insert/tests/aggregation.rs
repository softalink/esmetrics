//! Stream aggregation and rate limiting, which collect the samples before writing them.
mod support;

use esm_runtime::clock;
use support::{post, series};

#[test]
fn aggregation() {
    let config = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(config.path(), "- match: agg_v\n  interval: 1h\n  outputs: [total]\n  flush_on_shutdown: true\n")
        .unwrap();
    let flag = format!("-streamAggr.config={}", config.path().to_str().unwrap());
    esm_app_insert::common::start_ingestion_rate_limiter(1_000_000);
    let _dir = support::start(&[&flag], Default::default());

    let now = clock::now_millis() / 1000 * 1000;
    let body = format!("agg,host=a v=1,w=2 {}\nkept,host=a v=3 {}\n", now * 1_000_000, now * 1_000_000);
    assert_eq!(post("/write", body).status, 204);
    // The matched samples are consumed, the others are stored.
    let got = series(".*");
    assert_eq!(got.keys().collect::<Vec<_>>(), ["agg_w,host=a", "kept_v,host=a"]);
    assert_eq!(got["kept_v,host=a"], [(now, 3.0)]);

    let mut page = String::new();
    esm_runtime::metrics::write_prometheus(&mut page);
    assert!(page.contains("vminsert_streamagg_config_last_reload_successful 1\n"), "{page}");

    esm_app_insert::common::stop_ingestion_rate_limiter();
    support::stop();
}
