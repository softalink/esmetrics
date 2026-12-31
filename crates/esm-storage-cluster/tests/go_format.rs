//! Compares the encodings with the ones of the Go cluster version. `tools/tenant_format/run.sh` updates `go_format.txt`.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use esm_cache::workingsetcache::Cache;
use esm_encoding::encoding::MarshalType;
use esm_mergeset::TableSearch;
use esm_runtime::clock;
use esm_storage_cluster::storage::block_header::BlockHeader;
use esm_storage_cluster::storage::block_stream_reader::BlockStreamReader;
use esm_storage_cluster::storage::index_db::{IndexDb, IndexDbEnv, generate_tsid};
use esm_storage_cluster::storage::inmemory_part::InmemoryPart;
use esm_storage_cluster::storage::metaindex_row::MetaindexRow;
use esm_storage_cluster::storage::metric_name::{MetricName, marshal_metric_name_raw};
use esm_storage_cluster::storage::partition::PartitionIndex;
use esm_storage_cluster::storage::raw_row::RawRow;
use esm_storage_cluster::storage::time::{MSEC_PER_DAY, TimeRange};
use esm_storage_cluster::storage::tsid::Tsid;
use esm_storage_cluster::storage::{MetricRow, Metrics, OpenOptions, Storage};
use esm_storage_cluster::tenant::Tenant;

const FIRST_DATE: u64 = 20_000;

/// Returns the values of the given kind from the file written by Go.
fn golden(kind: &str) -> Vec<Vec<u8>> {
    let from_hex =
        |s: &str| (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect::<Vec<_>>();
    let lines = include_str!("../testdata/go_format.txt").lines().map(|line| line.split_once(' ').unwrap());
    let values: Vec<_> = lines.filter(|&(k, _)| k == kind).map(|(_, value)| from_hex(value)).collect();
    assert!(!values.is_empty(), "missing {kind}");
    values
}

struct Series {
    raw: Vec<u8>,
    mn: MetricName,
    name: Vec<u8>,
    tsid: Tsid,
}

/// The same list as in `tools/tenant_format/export.go`.
fn series() -> Vec<Series> {
    let tenants = [(0, 0), (1, 2), (0x0102_0001, 0xfffe_0102), (2, 0), (0, 7)];
    let names: [&[(&str, &str)]; 3] = [
        &[("__name__", "cpu_usage"), ("job", "node"), ("instance", "a:9100")],
        &[("__name__", "foo.bar.baz"), ("x", "a\0b\x01c\x02d"), ("empty", "")],
        &[("dc", "west")],
    ];
    let mut result = Vec::new();
    for (account_id, project_id) in tenants {
        for labels in names {
            let mut raw = Vec::new();
            let tenant = Tenant { account_id, project_id };
            marshal_metric_name_raw(&mut raw, tenant, labels.iter().map(|(k, v)| (k.as_bytes(), v.as_bytes())));
            let mut mn = MetricName::default();
            mn.unmarshal_raw(&raw).unwrap();
            mn.sort_tags();
            let mut name = Vec::new();
            mn.marshal(&mut name);
            let tsid = Tsid { metric_id: 1000 + result.len() as u64, ..generate_tsid(&mn) };
            result.push(Series { raw, mn, name, tsid });
        }
    }
    result
}

fn open_index(path: &Path, disable_per_day_index: bool) -> IndexDb {
    let new_cache = || Cache::new(1 << 20);
    let env = IndexDbEnv::new(disable_per_day_index, 0, Arc::default(), new_cache(), new_cache());
    IndexDb::must_open(1, TimeRange { min_timestamp: 0, max_timestamp: 1 << 60 }, "test", path, Arc::new(env), false)
}

fn items(db: &IndexDb) -> Vec<Vec<u8>> {
    db.debug_flush();
    let mut ts = TableSearch::new(db.table(), false);
    ts.seek(&[]);
    let mut result = Vec::new();
    while ts.next_item().unwrap() {
        result.push(ts.item().to_vec());
    }
    result
}

/// Returns the directory for the files which `run.sh` checks with Go, or a temporary one.
fn output_dir(name: &str) -> (PathBuf, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::env::var_os("TENANT_FORMAT_DIR").map_or_else(|| tmp.path().to_path_buf(), PathBuf::from);
    (root.join(name), tmp)
}

#[test]
fn names_ids_and_headers_are_equal() {
    let kinds = ["raw_name", "name", "display", "tsid", "block_header", "metaindex_row"].map(golden);
    let series = series();
    assert_eq!(size_of::<Tsid>(), 32);
    for (i, s) in series.iter().enumerate() {
        let [raw, name, display, tsid, block_header, metaindex_row] = kinds.each_ref().map(|values| &values[i]);
        assert_eq!((&s.raw, &s.name), (raw, name));
        assert_eq!(s.mn.to_string().as_bytes(), display);
        let mut mn = MetricName::default();
        mn.unmarshal(name).unwrap();
        assert_eq!(mn, s.mn);

        let mut b = Vec::new();
        s.tsid.marshal(&mut b);
        assert_eq!(&b, tsid);
        assert_eq!(Tsid::unmarshal(tsid).unwrap(), (s.tsid, &[][..]));

        let bh = BlockHeader {
            tsid: s.tsid,
            min_timestamp: 1000,
            max_timestamp: 2000 + i as i64,
            first_value: -5,
            timestamps_block_offset: 7,
            values_block_offset: 8,
            timestamps_block_size: 9,
            values_block_size: 10,
            rows_count: 11,
            scale: -3,
            timestamps_marshal_type: MarshalType::DELTA_CONST,
            values_marshal_type: MarshalType::CONST,
            precision_bits: 64,
        };
        b.clear();
        bh.marshal(&mut b);
        assert_eq!(&b, block_header);
        assert_eq!(BlockHeader::unmarshal(block_header).unwrap(), (bh, &[][..]));

        let mr = MetaindexRow {
            tsid: s.tsid,
            min_timestamp: 1000,
            max_timestamp: 2000 + i as i64,
            index_block_offset: 5,
            block_headers_count: 6,
            index_block_size: 7,
        };
        b.clear();
        mr.marshal(&mut b);
        assert_eq!(&b, metaindex_row);
        assert_eq!(MetaindexRow::unmarshal(metaindex_row).unwrap(), (mr, &[][..]));
    }
}

#[test]
fn truncated_names_are_rejected() {
    let mut mn = MetricName::default();
    for (len, name) in [(0, "accountID"), (3, "accountID"), (4, "projectID"), (7, "projectID")] {
        let err = mn.unmarshal_raw(&[0; 8][..len]).unwrap_err().to_string();
        assert!(err.contains(name), "{err}");
        assert_eq!(
            mn.unmarshal(&[0; 8][..len]).unwrap_err().to_string(),
            format!("too short src: {len} bytes; must be at least 8 bytes")
        );
    }
}

#[test]
fn raw_rows_are_sorted_as_in_go() {
    let row = |s: &Series| RawRow { tsid: s.tsid, timestamp: 1, value: 1.0, precision_bits: 64 };
    let rows: Vec<_> = series().iter().rev().map(row).collect();
    let mut bsr = BlockStreamReader::from_inmemory_part(Arc::new(InmemoryPart::from_rows(&rows)));
    let mut got = Vec::new();
    while bsr.next_block().unwrap() {
        let mut b = Vec::new();
        bsr.block().header().tsid.marshal(&mut b);
        got.push(b);
    }
    assert_eq!(got, golden("sorted_tsid"));
}

#[test]
fn index_items_are_equal_and_series_are_found() {
    let series = series();
    for (kind, disable_per_day_index) in [("per_day_item", false), ("global_item", true)] {
        let (path, _tmp) = if disable_per_day_index { output_dir("global_index") } else { output_dir("index") };
        let db = open_index(&path, disable_per_day_index);
        for (date, s) in (FIRST_DATE..).zip(&series) {
            db.create_all_indexes(date, &s.tsid, &s.name);
        }
        assert_eq!(items(&db), golden(kind));
        db.must_close();

        // There is nothing in the caches after opening the index again.
        let db = open_index(&path, disable_per_day_index);
        for (date, s) in (FIRST_DATE..).zip(&series) {
            let other = Tsid { tenant: Tenant { account_id: 5, ..s.tsid.tenant }, ..s.tsid };
            let is_registered = |tsid: &Tsid| {
                let mut is = db.index_search(tsid.tenant);
                if disable_per_day_index {
                    is.has_metric_id(tsid.metric_id)
                } else {
                    is.has_date_metric_id(date, tsid.metric_id)
                }
            };
            assert!(!is_registered(&other));
            assert!(is_registered(&s.tsid));

            let mut is = db.index_search(s.tsid.tenant);
            assert_eq!(is.get_tsid_by_metric_name(&s.name, date), Some(s.tsid));
            assert_eq!(is.search_tsid(date, s.tsid.metric_id), Some(s.tsid));
            let mut name = Vec::new();
            assert!(is.search_metric_name(&mut name, date, s.tsid.metric_id));
            assert_eq!(name, s.name);
            assert_eq!(db.index_search(other.tenant).search_tsid(date, s.tsid.metric_id), None);
        }
        db.must_close();
    }
}

#[test]
fn rows_with_common_tags_are_merged_as_in_go() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_index(dir.path(), false);
    // Rows are merged only when parts are merged, so create two parts.
    let rows = golden("row_to_merge");
    for start in [0, 1] {
        db.table().add_items(rows.iter().skip(start).step_by(2).map(Vec::as_slice));
        db.debug_flush();
    }
    db.must_close();
    let db = open_index(dir.path(), false);
    assert_eq!(items(&db), golden("merged_row"));
    db.must_close();
}

#[test]
fn storage_registers_equal_names_of_different_tenants() {
    let (path, _tmp) = output_dir("storage");
    let timestamp = clock::now_millis();
    let rows: Vec<_> = series()
        .into_iter()
        .enumerate()
        .map(|(i, s)| MetricRow { metric_name_raw: s.raw, timestamp, value: i as f64 })
        .collect();
    let new_series = |s: &Storage| {
        let mut m = Metrics::default();
        s.update_metrics(&mut m);
        m.new_timeseries_created
    };

    let s = Storage::must_open(&path, OpenOptions::default());
    s.add_rows(&rows, 64);
    assert_eq!(new_series(&s), rows.len() as u64);
    // The series must be found in the index when they are missing in the cache.
    s.debug_flush();
    s.reset_and_save_tsid_cache();
    s.register_metric_names(&esm_runtime::querytracer::Tracer::new(false, format_args!("")), &rows);
    assert_eq!(new_series(&s), rows.len() as u64);
    s.debug_flush();
    let ptw = s.table().must_get_partition(timestamp);
    for (r, expected) in rows.iter().zip(series()) {
        let mut mn = MetricName::default();
        mn.unmarshal_raw(&r.metric_name_raw).unwrap();
        mn.sort_tags();
        let mut name = Vec::new();
        mn.marshal(&mut name);
        let date = (timestamp / MSEC_PER_DAY) as u64;
        let tsid = ptw.idb().index_search(mn.tenant).get_tsid_by_metric_name(&name, date).unwrap();
        assert_eq!(Tsid { metric_id: expected.tsid.metric_id, ..tsid }, expected.tsid);
    }
    drop(ptw);
    s.must_close();
}
