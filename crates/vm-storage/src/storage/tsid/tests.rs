use super::*;
use crate::go_rand::Rand;
use crate::testutil::{HAS_TENANTS, tenant, tenant_with_ids};

#[test]
fn marshaled_tsid_size() {
    // This test makes sure marshaled format isn't changed.
    // If this test breaks then the storage format has been changed,
    // so it may become incompatible with the previously written data.
    let mut dst = Vec::new();
    Tsid::default().marshal(&mut dst);
    assert_eq!((dst.len(), MARSHALED_TSID_SIZE), (Tenant::SIZE + 24, Tenant::SIZE + 24));
}

#[test]
fn tsid_less() {
    #[track_caller]
    fn check(t1: Tsid, t2: Tsid, t1_less: bool, t2_less: bool) {
        assert_eq!((t1 < t2, t2 < t1), (t1_less, t2_less), "{t1:?} vs {t2:?}");
    }
    check(Tsid::default(), Tsid::default(), false, false);

    let mut t1 = Tsid { metric_id: 124, metric_group_id: 847, ..Tsid::default() };
    let mut t2 = Tsid { metric_id: 126, ..Tsid::default() };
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

/// Go generates random ids via `testing/quick`.
pub(in crate::storage) fn random_tsid(rng: &mut Rand) -> Tsid {
    // The sequence of random numbers stays the same without tenants.
    let tenant = if HAS_TENANTS { tenant_with_ids(rng.int63() as u32, rng.int63() as u32) } else { tenant() };
    Tsid {
        tenant,
        metric_group_id: (rng.int63() << 1 ^ rng.int63()) as u64,
        job_id: rng.int63() as u32,
        instance_id: rng.int63() as u32,
        metric_id: (rng.int63() << 1 ^ rng.int63()) as u64,
    }
}

#[test]
fn tsid_marshal_unmarshal() {
    let check = |tsid: Tsid| {
        let mut dst = Vec::new();
        tsid.marshal(&mut dst);
        assert_eq!(dst.len(), MARSHALED_TSID_SIZE);
        assert_eq!(Tsid::unmarshal(&dst).unwrap(), (tsid, &[][..]));

        let mut dst_new = b"foo".to_vec();
        tsid.marshal(&mut dst_new);
        assert_eq!(dst_new.strip_prefix(b"foo"), Some(&dst[..]), "unexpected prefixed dst");

        dst.extend_from_slice(b"bar");
        assert_eq!(Tsid::unmarshal(&dst).unwrap(), (tsid, &b"bar"[..]));
    };
    check(Tsid::default());
    let mut rng = Rand::new(1);
    for _ in 0..1000 {
        check(random_tsid(&mut rng));
    }
}

#[test]
fn merge_sorted_tsids() {
    let f = |tsidss: &[&[u64]], want: &[u64]| {
        let ids = |a: &[u64]| -> Vec<_> { a.iter().map(|&metric_id| Tsid { metric_id, ..Tsid::default() }).collect() };
        let tsidss: Vec<_> = tsidss.iter().map(|a| ids(a)).collect();
        let slices: Vec<_> = tsidss.iter().map(|a| &a[..]).collect();
        assert_eq!(super::merge_sorted_tsids(&slices), ids(want));
    };
    let all: Vec<u64> = (1..=16).collect();

    // empty slice
    f(&[], &[]);
    // slice of empty slices
    f(&[&[], &[], &[]], &[]);
    // all unique
    f(&[&[3, 7, 11, 15], &[1, 5, 9, 13], &[4, 8, 12, 16], &[2, 6, 10, 14]], &all);
    // with duplicates
    f(&[&[3, 5, 7, 11, 15], &[1, 5, 8, 9, 13], &[4, 6, 8, 12, 16], &[2, 6, 7, 10, 14]], &all);
    // variable length
    f(&[&[3, 7], &[1, 5, 9, 13], &[], &[4, 8, 16], &[2]], &[1, 2, 3, 4, 5, 7, 8, 9, 13, 16]);
}
