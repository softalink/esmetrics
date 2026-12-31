//! Writes and dumps indexes. It must match `gocompat/index_compat_test.go`.
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use esm_cache::workingsetcache::Cache;
use esm_mergeset::{TableMetrics, TableSearch};
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::index_db::{IndexDb, IndexDbEnv, StringSet, generate_tsid};
use esm_storage::storage::index_key::{NS_PREFIX_DATE_TAG_TO_METRIC_IDS, NS_PREFIX_TAG_TO_METRIC_IDS};
use esm_storage::storage::metric_name::MetricName;
use esm_storage::storage::partition::{CancelCheck, PartitionIndex};
use esm_storage::storage::tag_filters::TagFilters;
use esm_storage::storage::time::{MSEC_PER_DAY, TimeRange};
use esm_storage::tenant::Tenant;

use crate::data::START;

const SERIES: usize = 5000;
const MODES: [(&str, bool); 2] = [("index-per-day", false), ("index-global", true)];
const NO_DEADLINE: CancelCheck<'static> = &|| Ok(());
const START_DATE: u64 = (START / MSEC_PER_DAY) as u64;

fn metric_name(i: usize) -> MetricName {
    let mut mn = MetricName {
        tenant: Tenant {},
        metric_group: match i % 5 {
            0 => format!("servers.host{}.cpu.{}", i % 50, i % 7),
            1 => format!("special\x00\x01\x02.{}", i % 3),
            _ => format!("metric_{}", i % 20),
        }
        .into_bytes(),
        ..MetricName::default()
    };
    if i % 11 == 0 {
        mn.metric_group.extend_from_slice(format!("_{i}").as_bytes());
        return mn;
    }
    mn.add_tag("instance", format!("host-{i}"));
    mn.add_tag("job", format!("job-{}", i % 3));
    if i % 4 == 0 {
        mn.add_tag(b"tag\x01\xff", [b"\xfe\x00value\x02", format!("{}", i % 9).as_bytes()].concat());
    }
    if i % 1000 == 1 {
        mn.add_tag("long", [b'x', (i % 3) as u8].repeat(5000));
    }
    mn.sort_tags();
    mn
}

fn open(path: &Path, disable_per_day_index: bool) -> IndexDb {
    let tr = TimeRange::from_partition_timestamp(START);
    let env = IndexDbEnv::new(disable_per_day_index, 0, Arc::default(), Cache::new(1 << 20), Cache::new(1 << 20));
    IndexDb::must_open(tr.min_timestamp as u64, tr, "2026_01", path, Arc::new(env), false)
}

type Filter<'a> = (&'a [u8], &'a [u8], bool, bool);

fn new_filters(filters: &[Filter<'_>]) -> Arc<TagFilters> {
    let mut tfs = TagFilters::new(Tenant {});
    for &(key, value, is_negative, is_regexp) in filters {
        tfs.add(key, value, is_negative, is_regexp).unwrap();
    }
    Arc::new(tfs)
}

fn filters() -> Vec<Vec<Arc<TagFilters>>> {
    let tag = b"tag\x01\xff";
    vec![
        vec![],
        vec![new_filters(&[])],
        vec![new_filters(&[(b"", b"metric_12", false, false)])],
        vec![new_filters(&[(b"", b"metric_12", false, false), (b"job", b"job-1", false, false)])],
        vec![new_filters(&[
            (b"", b"metric_1.*", false, true),
            (b"job", b"job-1|job-2", false, true),
            (b"instance", b"host-1.*", true, true),
        ])],
        vec![new_filters(&[(b"", br"servers\.[^.]*\.cpu\.3", false, true)])],
        vec![new_filters(&[(b"", b"special\x00\x01\x02.1", false, false), (tag, b"\xfe\x00value\x024", false, false)])],
        vec![new_filters(&[(tag, b".+", true, true)]), new_filters(&[(b"job", b"", false, false)])],
        vec![new_filters(&[(b"missing", b"foo|", false, true), (b"job", b"job-0", true, false)])],
    ]
}

pub fn write(dir: &Path) {
    let qt = Tracer::new(false, format_args!(""));
    for (name, disable_per_day_index) in MODES {
        let db = open(&dir.join("rust").join(name), disable_per_day_index);
        let mut buf = Vec::new();
        for i in 0..SERIES {
            let mn = metric_name(i);
            let mut tsid = generate_tsid(&mn);
            tsid.metric_id = 1_767_571_200_000_000_000 + i as u64;
            let date = START_DATE + i as u64 % 2;
            buf.clear();
            mn.marshal(&mut buf);
            db.create_all_indexes(date, &tsid, &buf);
            if i % 10 == 0 {
                db.create_per_day_indexes(date + 1, &tsid, &buf);
            }
            if i % 1000 == 0 {
                db.debug_flush();
            }
        }
        db.debug_flush();
        let tfs = new_filters(&[(b"instance", b"host-.*7", false, true)]);
        db.delete_series(NO_DEADLINE, &qt, &[tfs], 1_000_000).unwrap();
        db.must_close();
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().fold(String::with_capacity(2 * b.len()), |mut s, ch| {
        write!(s, "{ch:02x}").unwrap();
        s
    })
}

/// Returns unique lines with all the entries. Rows with multiple metric ids depend on the merges, so they are split.
fn entries(db: &IndexDb) -> BTreeSet<String> {
    let mut lines = BTreeSet::new();
    let mut ts = TableSearch::new(db.table(), false);
    ts.seek(b"");
    while ts.next_item().unwrap() {
        let item = ts.item();
        let tags_start = match item[0] {
            NS_PREFIX_TAG_TO_METRIC_IDS => 1,
            NS_PREFIX_DATE_TAG_TO_METRIC_IDS => 9,
            _ => {
                lines.insert(hex(item));
                continue;
            }
        };
        let separators = item.iter().enumerate().skip(tags_start).filter(|&(_, &ch)| ch == 1);
        let (prefix, metric_ids) = item.split_at(separators.map(|(i, _)| i + 1).nth(1).unwrap());
        lines.extend(metric_ids.chunks(8).map(|metric_id| hex(&[prefix, metric_id].concat())));
    }
    lines
}

fn dump(db: &IndexDb, dump_path: &Path) {
    let qt = &Tracer::new(false, format_args!(""));
    let mut w = BufWriter::new(File::create(dump_path).unwrap());
    let max = 1_000_000;
    for line in entries(db) {
        writeln!(w, "{line}").unwrap();
    }
    let dump_set = |w: &mut BufWriter<File>, name: &str, set: StringSet| {
        for s in BTreeSet::from_iter(set) {
            writeln!(w, "{name} {}", hex(&s)).unwrap();
        }
    };
    writeln!(w, "series {}", db.get_series_count(NO_DEADLINE, Tenant {}).unwrap()).unwrap();
    for (min_timestamp, max_timestamp) in [(START, START), (START, START + 2 * MSEC_PER_DAY), (0, i64::MAX)] {
        let tr = TimeRange { min_timestamp, max_timestamp };
        for (i, tfss) in filters().iter().enumerate() {
            writeln!(w, "filters {i} on [{min_timestamp}, {max_timestamp}]").unwrap();
            for t in db.search_tsids(NO_DEADLINE, qt, tfss, tr, max).unwrap() {
                writeln!(w, "tsid {} {} {} {}", t.metric_group_id, t.job_id, t.instance_id, t.metric_id).unwrap();
            }
            let mut names = db.search_metric_names(NO_DEADLINE, qt, tfss, tr, max).unwrap();
            names.sort_unstable();
            for name in names {
                writeln!(w, "name {}", hex(&name)).unwrap();
            }
            dump_set(&mut w, "label", db.search_label_names(NO_DEADLINE, qt, Tenant {}, tfss, tr, max, max).unwrap());
            for label in [&b"__name__"[..], b"job", b"tag\x01\xff"] {
                let values = db.search_label_values(NO_DEADLINE, qt, Tenant {}, label, tfss, tr, max, max).unwrap();
                dump_set(&mut w, "value", values);
            }
            let status = db.get_tsdb_status(NO_DEADLINE, qt, Tenant {}, tfss, START_DATE, b"job", 7, max).unwrap();
            writeln!(w, "status {} {}", status.total_series, status.total_label_value_pairs).unwrap();
            for e in [
                status.series_count_by_metric_name,
                status.series_count_by_label_name,
                status.series_count_by_focus_label_value,
                status.series_count_by_label_value_pair,
                status.label_value_count_by_label_name,
            ]
            .iter()
            .flatten()
            {
                writeln!(w, "top {} {}", hex(&e.name), e.count).unwrap();
            }
        }
        let paths =
            db.search_graphite_paths(NO_DEADLINE, qt, Tenant {}, tr, b"", b"servers.host{1,2}*.*.[1-3]", max).unwrap();
        dump_set(&mut w, "path", paths);
    }
    w.flush().unwrap();
}

/// Dumps the indexes written by both sides.
pub fn read(dir: &Path) {
    for side in ["go", "rust"] {
        for (name, disable_per_day_index) in MODES {
            let db = open(&dir.join(side).join(name), disable_per_day_index);
            dump(&db, &dir.join(format!("{side}-{name}.by-rust")));
            db.must_close();
        }
    }
}

const BENCH_SERIES: usize = 100_000;

fn bench_metric_name(i: usize) -> MetricName {
    let mut mn = MetricName {
        tenant: Tenant {},
        metric_group: format!("cpu_usage_{}", i % 10).into_bytes(),
        ..MetricName::default()
    };
    let host = i / 10;
    mn.add_tag("hostname", format!("host_{host}"));
    mn.add_tag("region", format!("region-{}", host % 9));
    mn.add_tag("datacenter", format!("datacenter-{}", host % 27));
    mn.add_tag("rack", format!("{}", host % 100));
    mn.add_tag("os", "Ubuntu16.04LTS");
    mn.add_tag("team", format!("team-{}", host % 5));
    mn.sort_tags();
    mn
}

/// Returns the CPU time of the process in nanoseconds with the precision of 10ms.
fn process_cpu_nanos() -> u64 {
    let stat = std::fs::read_to_string("/proc/self/stat").expect("stat must be readable");
    let fields: Vec<_> = stat.rsplit(')').next().unwrap_or_default().split_whitespace().collect();
    (fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()) * 10_000_000
}

fn print_parts(db: &IndexDb) {
    let mut m = TableMetrics::default();
    db.table().update_metrics(&mut m);
    println!("{} in-memory parts, {} file parts", m.inmemory_parts_count, m.file_parts_count);
}

/// The same work as in `TestGoCompatIndexBench`.
pub fn bench(dir: &Path) {
    let db = open(&dir.join("rust-index-bench"), false);
    let qt = &Tracer::new(false, format_args!(""));
    let series: Vec<_> = (0..BENCH_SERIES)
        .map(|i| {
            let mn = bench_metric_name(i);
            let mut name = Vec::new();
            mn.marshal(&mut name);
            (name, generate_tsid(&mn))
        })
        .collect();
    let start = process_cpu_nanos();
    for (name, tsid) in &series {
        db.create_per_day_indexes(START_DATE, tsid, name);
        db.create_per_day_indexes(START_DATE + 1, tsid, name);
    }
    db.debug_flush();
    let print = |name: &str, cpu_per_op: f64| println!("{name:40} {cpu_per_op:10.1} cpu-ns/op");
    print("register series on 2 days", (process_cpu_nanos() - start) as f64 / (2 * BENCH_SERIES) as f64);

    // Wait for background merges, since the speed of searches depends on the number of parts.
    std::thread::sleep(Duration::from_secs(3));
    print_parts(&db);
    // Prints the best result for a single thread. The CPU time of background merges isn't included.
    let measure = |name: &str, ops: usize, f: &mut dyn FnMut(usize)| {
        let durations = (0..5).map(|i| {
            let start = Instant::now();
            f(i);
            start.elapsed()
        });
        print(name, durations.min().unwrap_or_default().as_nanos() as f64 / ops as f64);
    };
    let mut is = db.index_search(Tenant {});
    measure("TSID by metric name", BENCH_SERIES, &mut |_| {
        for (name, tsid) in &series {
            assert_eq!(is.get_tsid_by_metric_name(name, START_DATE), Some(*tsid));
        }
    });
    drop(is);
    let tr = TimeRange { min_timestamp: START, max_timestamp: START };
    for (group, host) in
        [("cpu_usage_1", "host_.*"), ("cpu_usage_[1-3]", "host_1.*"), ("cpu_usage_.*", "host_1|host_2")]
    {
        measure(&format!("search TSIDs {group} {host}"), 1, &mut |i| {
            let tfss = [new_filters(&[
                (b"", group.as_bytes(), false, true),
                (b"hostname", host.as_bytes(), false, true),
                (b"x", format!("{i}").as_bytes(), true, false),
            ])];
            db.search_tsids(NO_DEADLINE, qt, &tfss, tr, 1_000_000).unwrap();
        });
    }
    measure("label names", 1, &mut |_| {
        db.search_label_names(NO_DEADLINE, qt, Tenant {}, &[], tr, 1_000_000, 1_000_000).unwrap();
    });
    measure("TSDB status", 1, &mut |_| {
        db.get_tsdb_status(NO_DEADLINE, qt, Tenant {}, &[], START_DATE, b"", 10, 1_000_000).unwrap();
    });
    db.must_close();
}
