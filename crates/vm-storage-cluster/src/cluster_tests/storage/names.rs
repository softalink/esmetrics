//! Ids, names and filters of tenants.
use std::borrow::Cow;

use crate::storage::block::Block;
use crate::storage::block_header::BlockHeader;
use crate::storage::index_db::match_name;
use crate::storage::metaindex_row::MetaindexRow;
use crate::storage::metric_name::{MetricName, marshal_metric_name_raw};
use crate::storage::native_block::NativeBlock;
use crate::storage::tag_filters::TagFilters;
use crate::storage::time::TimeRange;
use crate::storage::tsid::{MARSHALED_TSID_SIZE, Tsid};
use crate::storage::{MetricRow, SearchQuery, TenantToken, marshal_metric_row, unmarshal_metric_rows};
use crate::tenant::{Tenant, TenantSets};
use crate::testutil::{metric_name, tenant, tenant_with_ids};

#[test]
fn marshaled_sizes() {
    let mut tsid = Vec::new();
    Tsid::default().marshal(&mut tsid);
    let mut block_header = Vec::new();
    BlockHeader::default().marshal(&mut block_header);
    assert_eq!((tsid.len(), MARSHALED_TSID_SIZE, block_header.len()), (32, 32, 89));
}

#[test]
fn metaindex_row_reset() {
    let tsid = Tsid { tenant: tenant_with_ids(342, 0), metric_id: 234, ..Tsid::default() };
    let mut mr = MetaindexRow { tsid, ..MetaindexRow::default() };
    assert_ne!(mr, MetaindexRow::default());
    mr.reset();
    assert_eq!(mr, MetaindexRow::default());
}

#[test]
fn tsid_less() {
    #[track_caller]
    fn check(t1: Tsid, t2: Tsid, t1_less: bool, t2_less: bool) {
        assert_eq!((t1 < t2, t2 < t1), (t1_less, t2_less), "{t1:?} vs {t2:?}");
    }
    let (mut t1, mut t2) = (Tsid::default(), Tsid::default());
    check(t1, t2, false, false);

    t2.metric_id = 345;
    t1.tenant.account_id = 123;
    check(t1, t2, false, true);

    t2 = t1;
    t2.metric_id = 123;
    t1.tenant.project_id = 8473;
    check(t1, t2, false, true);

    t2 = t1;
    t2.metric_id = 123;
    t1.metric_group_id = 847;
    check(t1, t2, false, true);

    t2 = t1;
    t2.metric_id = 123;
    t1.job_id = 84;
    check(t1, t2, false, true);

    t2 = t1;
    t2.metric_id = 123;
    t1.instance_id = 8478;
    check(t1, t2, false, true);

    t2 = t1;
    t1.metric_id = 123_847;
    check(t1, t2, false, true);

    t2 = t1;
    check(t1, t2, false, false);
}

#[test]
fn metric_name_string() {
    let mut mn = MetricName { tenant: tenant_with_ids(123, 456), ..metric_name("foobar", &[]) };
    assert_eq!(mn.to_string(), "AccountID=123, ProjectID=456, foobar{}");
    mn = MetricName { tenant: Tenant::default(), ..metric_name("abc", &[("foo", "bar"), ("baz", "123")]) };
    assert_eq!(mn.to_string(), r#"AccountID=0, ProjectID=0, abc{baz="123",foo="bar"}"#);
}

#[test]
fn metric_name_marshal_without_tenant() {
    let mn = metric_name("foo", &[("a", "b")]);
    let (mut with_tenant, mut without_tenant) = (Vec::new(), Vec::new());
    mn.marshal(&mut with_tenant);
    mn.marshal_without_tenant(&mut without_tenant);
    assert_eq!(with_tenant, [&[0, 0, 0, 12, 0, 0, 0, 34], &without_tenant[..]].concat());

    let mut got = mn.clone();
    got.unmarshal_without_tenant(&without_tenant).unwrap();
    assert_eq!(got, MetricName { tenant: Tenant::default(), ..mn });
}

/// Exported blocks don't contain the tenant.
#[test]
fn native_block_has_no_tenant() {
    let mn = metric_name("foo", &[("a", "b")]);
    let (mut name, mut data) = (Vec::new(), Vec::new());
    mn.marshal_without_tenant(&mut name);
    let mut block = Block::default();
    block.init(Tsid::default(), &[1000, 2000], &[5, 7], 0, 64);
    block.marshal_portable(&mut data);
    let got = NativeBlock::decode(&name, &data, TimeRange { min_timestamp: 0, max_timestamp: 5000 }).unwrap();
    assert_eq!(got.metric_name, MetricName { tenant: Tenant::default(), ..mn });
    assert_eq!((got.timestamps, got.values), (vec![1000, 2000], vec![5.0, 7.0]));
}

#[test]
fn tag_filters_string() {
    let mut tfs = TagFilters::new(tenant());
    tfs.add(b"", b"metric_name", false, false).unwrap();
    tfs.add(b"tag_n", b"n_value", true, false).unwrap();
    assert_eq!(tfs.to_string(), r#"{AccountID=12,ProjectID=34,__name__="metric_name",tag_n!="n_value"}"#);
}

/// The part of `TestMatchTagFilters` with other tenants. The filters are checked by the test for `match_name`.
#[test]
fn match_tag_filters() {
    let mut mn = MetricName {
        tenant: tenant_with_ids(123, 456),
        metric_group: b"foobar_metric".to_vec(),
        ..MetricName::default()
    };
    (0..5).for_each(|i| mn.add_tag(format!("key {i}"), format!("value {i}")));
    let mut name = Vec::new();
    mn.marshal(&mut name);
    let mut tfs = TagFilters::new(tenant_with_ids(0, 0));
    for (tenant, want) in [((123, 457), false), ((124, 456), false), ((123, 456), true)] {
        tfs.reset(tenant_with_ids(tenant.0, tenant.1));
        tfs.add(b"", b"foobar_metric", false, false).unwrap();
        let mut refs: Vec<_> = tfs.tfs.iter().map(Cow::Borrowed).collect();
        assert_eq!(match_name::match_tag_filters(&name, &mut refs).unwrap(), want, "{tenant:?}");
    }
}

#[test]
fn search_query_tenants() {
    let sq = SearchQuery::new(tenant(), -5, 10, Vec::new(), 7);
    let token = TenantToken { account_id: 12, project_id: 34 };
    assert_eq!((&sq.tenant_tokens[..], sq.is_multi_tenant, sq.min_timestamp), (&[token][..], false, 0));

    let tokens = vec![token, TenantToken { account_id: 1, project_id: 2 }];
    let sq = SearchQuery::new_multi_tenant(tokens.clone(), -5, 10, Vec::new(), 0);
    assert_eq!((&sq.tenant_tokens, sq.is_multi_tenant, sq.min_timestamp, sq.max_metrics), (&tokens, true, 0, 0));
    let want = "tenants=[{accountID=12, projectID=34},{accountID=1, projectID=2}], filters=[], \
                timeRange=[1970-01-01T00:00:00Z..1970-01-01T00:00:00.01Z]";
    assert_eq!(sq.to_string(), want);
}

#[test]
fn metric_rows_marshal_unmarshal() {
    let new_row = |i: u32| {
        let mut metric_name_raw = Vec::new();
        marshal_metric_name_raw(&mut metric_name_raw, tenant_with_ids(i, i + 1), [(&b"a"[..], &b"b"[..])]);
        MetricRow { metric_name_raw, timestamp: i64::from(i) - 1, value: f64::from(i) }
    };
    let rows: Vec<_> = (0..3).map(new_row).collect();
    let mut data = Vec::new();
    rows.iter().for_each(|r| marshal_metric_row(&mut data, &r.metric_name_raw, r.timestamp, r.value));

    let refs: Vec<_> = rows.iter().map(MetricRow::as_ref).collect();
    let (mut got, mut src) = (Vec::new(), &data[..]);
    unmarshal_metric_rows(&mut got, &mut src, 2).unwrap();
    assert_eq!(got, refs[..2]);
    unmarshal_metric_rows(&mut got, &mut src, 100).unwrap();
    assert_eq!(got, refs);
    assert!(src.is_empty());

    // The valid rows precede the broken one.
    let (mut got, mut src) = (Vec::new(), &data[..data.len() - 1]);
    assert!(unmarshal_metric_rows(&mut got, &mut src, 100).is_err());
    assert_eq!(got, refs[..2]);
    assert_eq!(src.len(), data.len() / 3 - 1);
}

/// The format of `byTenant` in the files with metric ids of an hour.
#[test]
fn tenant_sets_marshal_unmarshal() {
    let mut sets = TenantSets::default();
    let mut data = Vec::new();
    sets.marshal(&mut data);
    assert_eq!(data, [0; 8]);

    sets.add(tenant_with_ids(1, 0x0203), 7);
    sets.add(tenant_with_ids(1, 0x0203), 0x0100);
    data.clear();
    sets.marshal(&mut data);
    let want: [&[u8]; 6] = [
        &[0, 0, 0, 0, 0, 0, 0, 1],
        &[0, 0, 0, 1],
        &[0, 0, 2, 3],
        &[0, 0, 0, 0, 0, 0, 0, 2],
        &[0, 0, 0, 0, 0, 0, 0, 7],
        &[0, 0, 0, 0, 0, 0, 1, 0],
    ];
    assert_eq!(data, want.concat());
    assert_eq!(TenantSets::unmarshal(&[&data[..], b"tail"].concat()).unwrap(), (sets, &b"tail"[..]));
    for len in 0..data.len() {
        assert!(TenantSets::unmarshal(&data[..len]).is_err(), "{len}");
    }
    // The counts are limited by the size of the data.
    assert!(TenantSets::unmarshal(&[0xff; 40]).is_err());
}
