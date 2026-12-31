//! Arguments which contain several tenants.
use std::sync::Arc;

use crate::storage::partition::PartitionIndex;
use crate::storage::time::MSEC_PER_DAY;
use crate::storage::{OpenOptions, SearchQuery, Storage, TenantToken};
use crate::testutil::*;

fn open(dir: &tempfile::TempDir) -> Arc<Storage> {
    Storage::must_open(dir.path(), OpenOptions::default())
}

/// Such arguments are bugs of callers. They must neither return the data of another tenant nor crash the server.
#[test]
fn different_tenants_in_arguments_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(&dir);
    let timestamp = date(2025, 3, 10);
    let [a, b] = [(12, 34), (12, 35)].map(|(account_id, project_id)| tenant_with_ids(account_id, project_id));
    for tenant in [a, b] {
        s.add_rows(&[tenant_metric_row(tenant, "m", &[("job", "x")], timestamp, 1.0)], 64);
    }
    s.debug_flush();
    let (qt, tr) = (&no_trace(), time_range(timestamp, timestamp));
    let day = (timestamp / MSEC_PER_DAY) as u64;
    let ptw = s.table().must_get_partition(timestamp);
    let idb = ptw.idb();
    let is_mismatch = |err: Option<anyhow::Error>| {
        let err = format!("{:#}", err.expect("expecting an error"));
        assert!(err.contains("different tenants: AccountID=12, ProjectID=34 and AccountID=12, ProjectID=35"), "{err}");
    };
    // Filters by name and by the requested label have fast paths, which don't search for metric ids.
    for filter in [("", "m", false, false), ("job", "x", false, false), ("job", "x|y", false, true)] {
        let other = [tenant_tag_filters(b, &[filter])];
        let mixed = [tenant_tag_filters(a, &[filter]), Arc::clone(&other[0])];
        for tfss in [&other[..], &mixed] {
            is_mismatch(s.search_label_names(NO_DEADLINE, qt, a, tfss, tr, 10, 10).err());
            is_mismatch(idb.search_label_names(NO_DEADLINE, qt, a, tfss, tr, 10, 10).err());
            for label in [&b"job"[..], b"__name__"] {
                is_mismatch(s.search_label_values(NO_DEADLINE, qt, a, label, tfss, tr, 10, 10).err());
                is_mismatch(idb.search_label_values(NO_DEADLINE, qt, a, label, tfss, tr, 10, 10).err());
            }
            is_mismatch(s.get_tsdb_status(NO_DEADLINE, qt, a, tfss, day, b"", 10, 10).err());
            is_mismatch(idb.get_tsdb_status(NO_DEADLINE, qt, a, tfss, day, b"", 10, 10).err());
        }
        is_mismatch(s.search_tsids(NO_DEADLINE, qt, &mixed, tr, 10).err());
        is_mismatch(idb.search_tsids(NO_DEADLINE, qt, &mixed, tr, 10).err());
        is_mismatch(s.search_metric_names(NO_DEADLINE, qt, &mixed, tr, 10).err());
        is_mismatch(idb.search_metric_names(NO_DEADLINE, qt, &mixed, tr, 10).err());
        is_mismatch(idb.search_metric_ids(NO_DEADLINE, qt, &mixed, tr, 10).err());
        is_mismatch(s.delete_series(NO_DEADLINE, qt, &mixed, 10).err());
        is_mismatch(idb.delete_series(NO_DEADLINE, qt, &mixed, 10).err());
    }
    assert!(idb.deleted_metric_ids().is_empty());
    drop(ptw);
    s.must_close();

    // The check doesn't depend on data: there are no partitions for this time.
    let dir = tempfile::tempdir().unwrap();
    let s = open(&dir);
    let mixed = [a, b].map(|tenant| tenant_tag_filters(tenant, &[("", "m", false, false)]));
    let tr = time_range(date(1980, 1, 1), date(1980, 1, 2));
    is_mismatch(s.search_label_names(NO_DEADLINE, qt, a, &mixed, tr, 10, 10).err());
    is_mismatch(s.search_label_values(NO_DEADLINE, qt, a, b"job", &mixed, tr, 10, 10).err());
    is_mismatch(s.get_tsdb_status(NO_DEADLINE, qt, a, &mixed, 3700, b"", 10, 10).err());
    is_mismatch(s.search_tsids(NO_DEADLINE, qt, &mixed, tr, 10).err());
    is_mismatch(s.search_metric_names(NO_DEADLINE, qt, &mixed, tr, 10).err());
    is_mismatch(s.delete_series(NO_DEADLINE, qt, &mixed, 10).err());
    s.must_close();
}

#[test]
fn search_query_has_a_single_tenant() {
    let sq = SearchQuery::new(tenant(), 1, 2, Vec::new(), 3);
    let token = TenantToken { account_id: 12, project_id: 34 };
    assert_eq!(
        (TenantToken { account_id: sq.account_id, project_id: sq.project_id }, &sq.tenant_tokens[..]),
        (token, &[token][..])
    );
    // The query survives the marshaling for the RPC, which puts the tenant from the tokens first.
    let mut data = Vec::new();
    sq.tenant_tokens[0].marshal(&mut data);
    sq.marshal_without_tenant(&mut data);
    assert_eq!(SearchQuery::unmarshal(&data).unwrap(), (sq, &[][..]));
}
