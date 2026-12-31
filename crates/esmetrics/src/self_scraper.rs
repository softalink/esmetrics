//! Port of `self_scraper.go`: storing the metrics of the `/metrics` page of this process.
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{Sender, select, tick};
use esm_encoding::decimal::STALE_NAN;
use esm_protocol::prommetadata;
use esm_protocol::protoparser::prometheus::{Metadata, Rows};
use esm_runtime::{appmetrics, clock, errorf, flag, infof, panicf};
use esm_storage::storage::MetricRow;
use esm_storage::storage::metric_name::marshal_metric_name_raw;
use esm_storage::storage::metricsmetadata;
use esm_storage::tenant::Tenant;
use esm_storage::timeserieslimits;

flag!(SELF_SCRAPE_INTERVAL: Duration, "selfScrapeInterval", Duration::ZERO,
    "Interval for self-scraping own metrics at /metrics page");
flag!(SELF_SCRAPE_INSTANCE: String, "selfScrapeInstance", "self".into(),
    "Value for 'instance' label, which is added to self-scraped metrics");
flag!(SELF_SCRAPE_JOB: String, "selfScrapeJob", "victoria-metrics".into(),
    "Value for 'job' label, which is added to self-scraped metrics");

/// The running self-scraper.
pub struct SelfScraper {
    stop: Sender<()>,
    thread: JoinHandle<()>,
}

impl SelfScraper {
    /// Starts the scraper, unless `-selfScrapeInterval` disables it.
    pub fn start() -> Option<Self> {
        let interval = *SELF_SCRAPE_INTERVAL.get();
        if interval.is_zero() {
            return None;
        }
        let (stop, stopped) = crossbeam_channel::bounded(0);
        let run = move || {
            infof!("started self-scraping `/metrics` page with interval {:.3} seconds", interval.as_secs_f64());
            let ticker = tick(interval);
            loop {
                select! {
                    recv(stopped) -> _ => break,
                    recv(ticker) -> _ => scrape(false),
                }
            }
            scrape(true);
            infof!("stopped self-scraping `/metrics` page");
        };
        match std::thread::Builder::new().name("self-scraper".to_owned()).spawn(run) {
            Ok(thread) => Some(Self { stop, thread }),
            Err(e) => panicf!("FATAL: cannot start the self-scraper thread: {}", e),
        }
    }

    /// Stores stale markers for the scraped series and stops.
    pub fn stop(self) {
        drop(self.stop);
        // A panic in the thread has already been reported by the panic hook.
        let _ = self.thread.join();
    }
}

fn scrape(send_stale_markers: bool) {
    let timestamp = clock::now_nanos() / 1_000_000;
    let mut page = String::new();
    appmetrics::write_prometheus_metrics(&mut page);
    let (rows, metadata) = parse_page(page.as_bytes(), timestamp, send_stale_markers);
    let storage = esm_app_storage::storage();
    if let Err(e) = storage.write_rows(&rows) {
        errorf!("cannot store self-scraped metrics: {}", e);
    }
    if !metadata.is_empty()
        && let Err(e) = storage.write_metadata(&metadata)
    {
        errorf!("cannot store self-scraped metrics metadata: {}", e);
    }
}

fn parse_page(page: &[u8], timestamp: i64, stale: bool) -> (Vec<MetricRow>, Vec<metricsmetadata::Row>) {
    let mut scratch = Vec::new();
    let mut rows = Rows::default();
    let mut metadata: Vec<Metadata> = Vec::new();
    if prommetadata::is_enabled() {
        rows.unmarshal_with_metadata(&mut metadata, page, &mut scratch, None);
    } else {
        rows.unmarshal_with_err_logger(page, &mut scratch, None);
    }
    let mut labels: Vec<(&[u8], &[u8])> = Vec::new();
    let mut metric_rows = Vec::with_capacity(rows.len());
    for r in rows.iter() {
        labels.clear();
        labels.push((b"", r.metric));
        labels.push((b"job", SELF_SCRAPE_JOB.get().as_bytes()));
        labels.push((b"instance", SELF_SCRAPE_INSTANCE.get().as_bytes()));
        labels.extend(r.tags.iter().map(|t| (t.key, t.value)));
        if timeserieslimits::is_exceeding(labels.iter().copied()) {
            continue;
        }
        let mut metric_name_raw = Vec::new();
        marshal_metric_name_raw(&mut metric_name_raw, Tenant {}, labels.iter().copied());
        metric_rows.push(MetricRow { metric_name_raw, timestamp, value: if stale { STALE_NAN } else { r.value } });
    }
    let metadata = metadata
        .iter()
        .map(|m| metricsmetadata::Row {
            metric_family_name: m.metric.to_vec(),
            help: m.help.to_vec(),
            metric_type: m.metric_type.0,
            ..Default::default()
        })
        .collect();
    (metric_rows, metadata)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_job_and_instance_and_stale_markers() {
        let page = b"foo{a=\"b\"} 12\nbar 3\n";
        let (rows, metadata) = parse_page(page, 1000, false);
        let shown: Vec<String> = rows.iter().map(ToString::to_string).collect();
        assert_eq!(
            shown,
            [
                r#"foo{job="victoria-metrics",instance="self",a="b"} (Timestamp=1000, Value=12.000000)"#,
                r#"bar{job="victoria-metrics",instance="self"} (Timestamp=1000, Value=3.000000)"#
            ]
        );
        assert!(metadata.is_empty() || !prommetadata::is_enabled());
        let (rows, _) = parse_page(page, 1000, true);
        assert!(rows.iter().all(|r| r.value.to_bits() == STALE_NAN.to_bits()));
    }
}
