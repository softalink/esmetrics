//! Compatibility of whole storages.
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use esm_runtime::querytracer::Tracer;
use esm_storage::storage::block::Block;
use esm_storage::storage::metric_name::{marshal_metric_group_raw, marshal_metric_name_raw};
use esm_storage::storage::partition::CancelCheck;
use esm_storage::storage::tag_filters::TagFilters;
use esm_storage::storage::time::{MSEC_PER_DAY, TimeRange};
use esm_storage::storage::{MetricRow, Metrics, OpenOptions, Search, Storage};
use esm_storage::tenant::Tenant;

use crate::data::Rand;

const SERIES: u64 = 200;
const DELETED_HOST: &str = "h3";
/// 2025-01-01
const YEAR_START: i64 = 1_735_689_600_000;
/// Months with the number of days since the start of the year. The last one receives the deleted series again.
const MONTHS: [(u64, i64); 4] = [(3, 59), (4, 90), (5, 120), (6, 151)];
const NO_DEADLINE: CancelCheck<'static> = &|| Ok(());
const NO_LIMIT: usize = 1_000_000;

/// The same rows as in `storageCompatRows` from Go.
fn rows((month, first_day): (u64, i64), is_needed: impl Fn(&str) -> bool) -> Vec<MetricRow> {
    let mut r = Rand::new(month);
    let mut mrs = Vec::new();
    for day in [1, 2, 3, 15, 28] {
        let start = YEAR_START + (first_day + day - 1) * MSEC_PER_DAY;
        for n in 0..5 {
            for i in 0..SERIES {
                let mut value = r.next(1000) as f64 / 8.0;
                if i % 20 == 1 {
                    value = n as f64 * 1e6;
                }
                let timestamp = start + n * 60000 + r.next(1000) as i64;
                let host = format!("h{}", i / 20);
                if !is_needed(&host) {
                    continue;
                }
                let special = [b"a\x00\x01\x02\xff", (i % 3).to_string().as_bytes()].concat();
                let mut metric_name_raw = Vec::new();
                let labels = [(&b"host"[..], host.as_bytes()), (b"special", &special)];
                marshal_metric_name_raw(&mut metric_name_raw, Tenant {}, labels);
                marshal_metric_group_raw(&mut metric_name_raw, format!("pt.m{}", i % 20).as_bytes());
                mrs.push(MetricRow { metric_name_raw, timestamp, value });
            }
        }
    }
    mrs
}

fn filters(key: &str, value: &str, is_regexp: bool) -> [Arc<TagFilters>; 1] {
    let mut tfs = TagFilters::new(Tenant {});
    tfs.add(key.as_bytes(), value.as_bytes(), false, is_regexp).unwrap();
    [Arc::new(tfs)]
}

fn no_trace() -> Tracer {
    Tracer::new(false, format_args!(""))
}

fn open(path: &Path) -> Arc<Storage> {
    let disable_per_day_index = path.to_string_lossy().ends_with("-global");
    Storage::must_open(path, OpenOptions { disable_per_day_index, ..OpenOptions::default() })
}

pub fn metrics(s: &Storage) -> Metrics {
    let mut m = Metrics::default();
    s.update_metrics(&mut m);
    m
}

pub fn write(dir: &Path) {
    for name in ["storage-per-day", "storage-global"] {
        let s = open(&dir.join("rust").join(name));
        for (i, month) in MONTHS.into_iter().enumerate() {
            if i == MONTHS.len() - 1 {
                s.debug_flush();
                s.delete_series(NO_DEADLINE, &no_trace(), &filters("host", DELETED_HOST, false), NO_LIMIT).unwrap();
            }
            s.add_rows(&rows(month, |_| true), 64);
        }
        s.debug_flush();
        s.must_close();
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn dump(s: &Storage, path: &Path) {
    let year = TimeRange { min_timestamp: YEAR_START, max_timestamp: YEAR_START + 365 * MSEC_PER_DAY - 1 };
    let april_2 = YEAR_START + 91 * MSEC_PER_DAY;
    let day = TimeRange { min_timestamp: april_2, max_timestamp: april_2 + MSEC_PER_DAY - 1 };
    let all = filters("", ".*", true);
    let qt = &no_trace();
    let mut lines = BTreeSet::new();

    let mut search = Search::new(NO_DEADLINE, qt, s, &all, year, NO_LIMIT).unwrap();
    while search.next_metric_block(NO_DEADLINE).unwrap() {
        let mut b = Block::default();
        search.block_ref().unwrap().must_read_block(&mut b);
        b.unmarshal_data().unwrap();
        let (mut timestamps, mut values) = (Vec::new(), Vec::new());
        b.append_rows_with_time_range_filter(&mut timestamps, &mut values, year);
        for (ts, value) in timestamps.iter().zip(values) {
            lines.insert(format!("sample {} {ts} {:x}", hex(search.metric_name()), value.to_bits()));
        }
    }
    drop(search);

    for (i, tr) in [year, day].into_iter().enumerate() {
        let mut add = |prefix: &str, names: anyhow::Result<Vec<Vec<u8>>>| {
            lines.extend(names.unwrap().iter().map(|name| format!("{prefix} {}", hex(name))));
        };
        add(&format!("name{i}"), s.search_metric_names(NO_DEADLINE, qt, &all, tr, NO_LIMIT));
        add(&format!("label_name{i}"), s.search_label_names(NO_DEADLINE, qt, Tenant {}, &[], tr, NO_LIMIT, NO_LIMIT));
        for label in ["__name__", "host", "special"] {
            let values =
                s.search_label_values(NO_DEADLINE, qt, Tenant {}, label.as_bytes(), &[], tr, NO_LIMIT, NO_LIMIT);
            add(&format!("label_value{i} {label}"), values);
        }
        add(&format!("graphite_path{i}"), s.search_graphite_paths(NO_DEADLINE, qt, Tenant {}, tr, b"*.m1*", NO_LIMIT));
    }
    lines.insert(format!("deleted {}", metrics(s).deleted_metrics_count));

    let mut w = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    lines.iter().for_each(|line| writeln!(w, "{line}").unwrap());
    w.flush().unwrap();
}

/// Dumps the storages written by both sides and adds the same rows again.
pub fn read(dir: &Path) {
    let pass = std::env::var("GOCOMPAT_PASS").unwrap_or_default();
    for (side, name) in [
        ("go", "storage-per-day"),
        ("go", "storage-global"),
        ("go", "storage-legacy"),
        ("rust", "storage-per-day"),
        ("rust", "storage-global"),
    ] {
        let s = open(&dir.join(side).join(name));
        dump(&s, &dir.join(format!("{side}-{name}.by-rust{pass}")));
        for (i, month) in MONTHS.into_iter().enumerate() {
            s.add_rows(&rows(month, |host| i == MONTHS.len() - 1 || host != DELETED_HOST), 64);
        }
        // All the series must be found in the index.
        assert_eq!(metrics(&s).new_timeseries_created, 0, "{side}/{name}: series are created again");
        s.must_close();
    }
}
