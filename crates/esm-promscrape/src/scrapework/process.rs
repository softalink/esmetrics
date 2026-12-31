//! Turning a response into pushed series, at once or in blocks, and the stale markers.
use std::borrow::Cow;
use std::cell::RefCell;
use std::io::BufReader;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Result, anyhow, bail};
use esm_encoding::encoding::{compress_zstd_level, decompress_zstd};
use esm_protocol::prommetadata;
use esm_protocol::protoparser::prometheus::{Metadata, Rows, are_identical_series_fast, get_rows_diff, stream};
use esm_runtime::gofmt::Quoted;
use esm_runtime::panicf;

use super::write_request::{AutoMetrics, LabelLimitExceeded, WriteRequestCtx};
use super::{METRICS, STALE_LIMIT, ScrapeWork, ScrapeWorker, State, Target, update_status};

thread_local! {
    /// The parsed rows and the buffer of their unescaped values, reused between scrapes.
    static ROWS: RefCell<(Rows<'static>, Vec<u8>)> = RefCell::default();
}

/// Go's stream parser reads through a 64 KiB `bufio.Reader`, which shapes the blocks and so
/// the number of pushes.
fn go_reader(data: &[u8]) -> BufReader<&[u8]> {
    BufReader::with_capacity(64 * 1024, data)
}

fn are_identical_series(cfg: &ScrapeWork, prev: &str, curr: &str) -> bool {
    // The changes need no tracking without stale markers, unless the series are limited.
    (cfg.no_stale_markers && cfg.series_limit <= 0) || are_identical_series_fast(prev, curr)
}

fn get_series_added(last_scrape: &str, curr_scrape: &str) -> usize {
    if curr_scrape.is_empty() {
        return 0;
    }
    get_rows_diff(curr_scrape, last_scrape).bytes().filter(|&c| c == b'\n').count()
}

fn sample_limit_error(cfg: &ScrapeWork) -> anyhow::Error {
    anyhow!(
        "the response from {} exceeds sample_limit={}; either reduce the sample count for the target or increase sample_limit",
        Quoted(&cfg.shown_url()),
        cfg.sample_limit
    )
}

impl ScrapeWorker {
    pub(super) fn load_last_scrape(&self, state: &State) -> Vec<u8> {
        let mut dst = Vec::with_capacity(state.last_scrape_len);
        if !state.last_scrape_compressed.is_empty()
            && let Err(e) = decompress_zstd(&mut dst, &state.last_scrape_compressed)
        {
            panicf!("BUG: cannot unpack compressed previous response: {:#}", e);
        }
        dst
    }

    fn store_last_scrape(state: &mut State, last_scrape: &str) {
        state.last_scrape_compressed.clear();
        if !last_scrape.is_empty() {
            compress_zstd_level(&mut state.last_scrape_compressed, last_scrape.as_bytes(), 1);
        }
        state.last_scrape_len = last_scrape.len();
    }

    /// The last part of a scrape, common to both modes.
    #[allow(clippy::too_many_arguments)]
    fn finish_scrape(
        &self,
        state: &mut State,
        last_scrape: &str,
        body: &str,
        identical: bool,
        was_successful: bool,
        ok: bool,
        real_timestamp: i64,
    ) {
        if identical {
            return;
        }
        // The stale markers of the disappeared metrics get the real scrape time, so that
        // queries return nothing after it.
        if was_successful || ok {
            self.target.send_stale_series(last_scrape, body, real_timestamp, false);
        }
        if ok {
            Self::store_last_scrape(state, body);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn process_data_one_shot(
        &self,
        state: &mut State,
        scrape_timestamp: i64,
        real_timestamp: i64,
        body: &[u8],
        duration_seconds: f64,
        read_result: Result<()>,
        this: &Arc<ScrapeWorker>,
    ) -> Result<()> {
        let target = &self.target;
        let cfg = self.config();
        let last_scrape = self.load_last_scrape(state);
        let last_scrape = String::from_utf8_lossy(&last_scrape);
        let mut body_str = String::from_utf8_lossy(body);
        let identical = are_identical_series(cfg, &last_scrape, &body_str);
        let was_successful = state.last_scrape_success;

        let mut err = read_result.err();
        let (rows, mut scratch) = ROWS.take();
        let mut rows: Rows = rows;
        let mut metadata = Vec::new();
        let mut wc = WriteRequestCtx::default();
        let mut samples_scraped = 0;
        let mut samples_post_relabeling = 0;
        {
            let log = |s: &str| target.log_parse_error(s);
            if err.is_some() {
                METRICS.failed.inc();
            } else if prommetadata::is_enabled() {
                rows.unmarshal_with_metadata(&mut metadata, body, &mut scratch, Some(&log));
            } else {
                rows.unmarshal_with_err_logger(body, &mut scratch, Some(&log));
            }
            if err.is_none() {
                samples_scraped = rows.len();
            }
            METRICS.scraped_samples.update(samples_scraped as f64);
            wc.add_metadata(&metadata);
            let mut scrape_err = None;
            if err.is_none() {
                scrape_err = rows
                    .iter()
                    .try_for_each(|r| wc.add_row(cfg, &r, scrape_timestamp, true))
                    .err()
                    .map(anyhow::Error::new);
            }
            if scrape_err.is_none() {
                samples_post_relabeling = wc.series_count();
                if cfg.sample_limit > 0 && samples_post_relabeling as i64 > cfg.sample_limit {
                    METRICS.skipped_by_sample_limit.inc();
                    scrape_err = Some(sample_limit_error(cfg));
                }
            }
            if scrape_err.is_some() {
                err = scrape_err;
                wc.reset();
            }
        }
        let up = err.is_none();
        if !up {
            body_str = Cow::Borrowed("");
        }
        state.last_scrape_success = up;
        // May exceed the number of added series if relabeling removes some of them.
        let series_added = if identical { 0 } else { get_series_added(&last_scrape, &body_str) };
        let mut samples_dropped = 0;
        if target.series_limit_exceeded.load(Ordering::Relaxed) || !identical {
            samples_dropped = wc.apply_series_limit(target);
        }
        let response_size = body_str.len();
        wc.add_auto_metrics(
            target,
            &AutoMetrics {
                up,
                scrape_duration_seconds: duration_seconds,
                scrape_response_size: response_size,
                samples_scraped,
                samples_post_relabeling,
                series_added,
                series_limit_samples_dropped: samples_dropped,
            },
            scrape_timestamp,
        );
        target.push_data(wc.write_request());
        drop(wc);
        drop(metadata);
        ROWS.set((rows.recycle(), scratch));

        self.finish_scrape(state, &last_scrape, &body_str, identical, was_successful, up, real_timestamp);

        update_status(this, up, real_timestamp, duration_seconds, response_size, samples_scraped, err.as_ref());
        err.map_or(Ok(()), Err)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn process_data_in_stream_mode(
        &self,
        state: &mut State,
        scrape_timestamp: i64,
        real_timestamp: i64,
        body: &[u8],
        duration_seconds: f64,
        this: &Arc<ScrapeWorker>,
    ) -> Result<()> {
        #[derive(Default)]
        struct Totals {
            scraped: AtomicUsize,
            post_relabeling: AtomicUsize,
            dropped: AtomicUsize,
        }
        let target = &self.target;
        let cfg = self.config();
        let last_scrape = self.load_last_scrape(state);
        let last_scrape = String::from_utf8_lossy(&last_scrape);
        let mut body_str = String::from_utf8_lossy(body);
        let identical = are_identical_series(cfg, &last_scrape, &body_str);
        let was_successful = state.last_scrape_success;

        let totals = Arc::new(Totals::default());
        let callback = {
            let (target, totals) = (Arc::clone(target), Arc::clone(&totals));
            move |rows: &Rows<'_>, metadata: &[Metadata<'_>]| -> Result<()> {
                let cfg = &target.config;
                let mut wc = WriteRequestCtx::default();
                totals.scraped.fetch_add(rows.len(), Ordering::Relaxed);
                for r in rows.iter() {
                    if let Err(LabelLimitExceeded) = wc.add_row(cfg, &r, scrape_timestamp, true) {
                        METRICS.skipped_by_label_limit.inc();
                        bail!(
                            "the response from {} contains samples with a number of labels exceeding label_limit={}; \
                             either reduce the labels count for the target or increase label_limit",
                            Quoted(&cfg.shown_url()),
                            cfg.label_limit
                        );
                    }
                }
                let n = totals.post_relabeling.fetch_add(wc.series_count(), Ordering::Relaxed) + wc.series_count();
                if cfg.sample_limit > 0 && n as i64 > cfg.sample_limit {
                    METRICS.skipped_by_sample_limit.inc();
                    return Err(sample_limit_error(cfg));
                }
                wc.add_metadata(metadata);
                if target.series_limit_exceeded.load(Ordering::Relaxed) || !identical {
                    let dropped = wc.apply_series_limit(&target);
                    totals.dropped.fetch_add(dropped, Ordering::Relaxed);
                }
                target.push_data(wc.write_request());
                Ok(())
            }
        };
        let log: stream::StreamErrLogger = {
            let target = Arc::clone(target);
            Some(Arc::new(move |s: &str| target.log_parse_error(s)))
        };
        let err =
            stream::parse(go_reader(body), scrape_timestamp, "", false, prommetadata::is_enabled(), callback, log)
                .err();

        let samples_scraped = totals.scraped.load(Ordering::Relaxed);
        METRICS.scraped_samples.update(samples_scraped as f64);
        // A failure marks the scrape as failed even if some samples were already pushed,
        // like in Prometheus.
        let up = err.is_none();
        if !up {
            body_str = Cow::Borrowed("");
            METRICS.failed.inc();
        }
        state.last_scrape_success = up;
        let series_added = if identical { 0 } else { get_series_added(&last_scrape, &body_str) };
        let response_size = body_str.len();
        target.push_auto_metrics(
            &AutoMetrics {
                up,
                scrape_duration_seconds: duration_seconds,
                scrape_response_size: response_size,
                samples_scraped,
                samples_post_relabeling: totals.post_relabeling.load(Ordering::Relaxed),
                series_added,
                series_limit_samples_dropped: totals.dropped.load(Ordering::Relaxed),
            },
            scrape_timestamp,
        );
        self.finish_scrape(state, &last_scrape, &body_str, identical, was_successful, up, real_timestamp);

        update_status(this, up, real_timestamp, duration_seconds, response_size, samples_scraped, err.as_ref());
        err.map_or(Ok(()), Err)
    }
}

impl Target {
    pub(super) fn push_auto_metrics(&self, am: &AutoMetrics, timestamp: i64) {
        let mut wc = WriteRequestCtx::default();
        wc.add_auto_metrics(self, am, timestamp);
        self.push_data(wc.write_request());
    }

    /// Sends stale markers for the series of `last_scrape` missing from `curr_scrape`.
    pub(crate) fn send_stale_series(
        self: &Arc<Self>,
        last_scrape: &str,
        curr_scrape: &str,
        timestamp: i64,
        add_auto_series: bool,
    ) {
        // Bounds the memory used when many targets disappear at once.
        let _permit = STALE_LIMIT.acquire();
        if self.config.no_stale_markers {
            return;
        }
        let diff = if curr_scrape.is_empty() {
            Cow::Borrowed(last_scrape)
        } else {
            Cow::Owned(get_rows_diff(last_scrape, curr_scrape))
        };
        if !diff.is_empty() {
            // In blocks, to save memory for targets with many series.
            let target = Arc::clone(self);
            let callback = move |rows: &Rows<'_>, _: &[Metadata<'_>]| -> Result<()> {
                let mut wc = WriteRequestCtx::stale();
                for r in rows.iter() {
                    if let Err(e) = wc.add_row(&target.config, &r, timestamp, true) {
                        target.log_error(&format!("cannot send stale markers: {e}"));
                        return Err(anyhow::Error::new(e));
                    }
                }
                // Keeps markers from being sent for series which the limit never let through.
                if target.series_limit_exceeded.load(Ordering::Relaxed) {
                    wc.apply_series_limit(&target);
                }
                wc.count_stale_samples();
                target.push_data(wc.write_request());
                Ok(())
            };
            let log: stream::StreamErrLogger = {
                let target = Arc::clone(self);
                Some(Arc::new(move |s: &str| target.log_error(s)))
            };
            if let Err(e) = stream::parse(go_reader(diff.as_bytes()), timestamp, "", false, false, callback, log) {
                self.log_error(&format!("cannot send stale markers: {e:#}"));
            }
        }
        if add_auto_series {
            let mut wc = WriteRequestCtx::stale();
            wc.add_auto_metrics(self, &AutoMetrics::default(), timestamp);
            wc.count_stale_samples();
            self.push_data(wc.write_request());
        }
    }
}
