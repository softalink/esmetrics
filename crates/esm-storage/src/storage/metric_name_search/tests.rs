use super::*;
use crate::storage::index_db::tests::{BASE_DATE, TIMESTAMP, get_or_create_tsid, marshal, new_test_env};
use crate::storage::metric_name::MetricName;
use crate::storage::partition::PartitionIndex;
use crate::storage::time::TimeRange;
use crate::testutil::tenant;

struct IndexRef(Arc<IndexDb>);

impl AsRef<IndexDb> for IndexRef {
    fn as_ref(&self) -> &IndexDb {
        &self.0
    }
}

#[test]
fn names_are_searched_in_all_indexes_and_cached() {
    let dir = tempfile::tempdir().unwrap();
    let env = Arc::new(new_test_env(false));
    let tr = TimeRange::from_partition_timestamp(TIMESTAMP);
    let mut names = Vec::new();
    let idbs: Vec<_> = ["a", "b"]
        .map(|name| {
            let idb = IndexDb::must_open(1, tr, name, &dir.path().join(name), Arc::clone(&env), false);
            let mn = MetricName { tenant: tenant(), metric_group: name.as_bytes().to_vec(), ..MetricName::default() };
            let tsid = get_or_create_tsid(&mut idb.index_search(tenant()), &mn, BASE_DATE);
            idb.debug_flush();
            names.push((tsid.metric_id, marshal(&mn)));
            Arc::new(idb)
        })
        .into();
    let new_search = |idbs: &[Arc<IndexDb>], use_sparse_cache| {
        let idbs = idbs.iter().map(|idb| IndexRef(Arc::clone(idb))).collect();
        MetricNameSearch::new(Arc::clone(&env), idbs, use_sparse_cache)
    };
    let check = |s: &MetricNameSearch<IndexRef>, is_expected: bool| {
        for (metric_id, name) in &names {
            // The name must be appended.
            let mut dst = b"foo".to_vec();
            assert_eq!(s.search(&mut dst, tenant(), BASE_DATE, *metric_id), is_expected);
            assert_eq!(dst, if is_expected { [b"foo", &name[..]].concat() } else { b"foo".to_vec() });
        }
    };
    check(&new_search(&idbs, true), true);
    // The previous search mustn't cache the names.
    check(&new_search(&[], false), false);
    check(&new_search(&idbs, false), true);
    check(&new_search(&[], false), true);
    check(&new_search(&[], true), false);
    idbs.iter().for_each(|idb| idb.must_close());
}
