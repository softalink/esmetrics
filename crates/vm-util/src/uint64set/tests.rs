//! Ports of `uint64set_test.go`. Go's nil `*Set` is an empty `Set` here.
use std::collections::HashSet;

use rand::{Rng, SeedableRng, rngs::StdRng};

use super::Set;

fn set_of(a: &[u64]) -> Set {
    let mut s = Set::new();
    for &v in a {
        s.add(v);
    }
    s
}

fn items(s: &Set) -> Vec<u64> {
    let mut dst = Vec::new();
    s.append_to(&mut dst);
    dst
}

fn expect_equal(s: &Set, m: &HashSet<u64>, what: &str) {
    assert_eq!(s.len(), m.len(), "{what}: unexpected s.len()");
    for v in items(s) {
        assert!(m.contains(&v), "{what}: missing value {v} in m");
    }
    // Additional check via has()
    for &v in m {
        assert!(s.has(v), "{what}: missing value {v} in s");
    }
    // Extra check via for_each()
    s.for_each(|part| {
        for v in part {
            assert!(m.contains(v), "{what}: missing value {v} in m inside for_each");
        }
        true
    });
}

fn check_set_ops(a: &[u64], b: &[u64]) {
    let ma: HashSet<u64> = a.iter().copied().collect();
    let mb: HashSet<u64> = b.iter().copied().collect();
    let m_union: HashSet<u64> = &ma | &mb;
    let m_intersect: HashSet<u64> = &ma & &mb;
    let sa = set_of(a);
    let mut sb = set_of(b);
    let sa_orig = sa.clone();
    assert!(sa_orig == sa);
    let sb_orig = sb.clone();
    assert!(sb_orig == sb);

    // sa.union(sb)
    let mut sa = sa;
    sa.union(&sb);
    expect_equal(&sa, &m_union, "sa.union(sb)");
    assert!(sb_orig == sb, "sb must not change after sa.union(sb)");

    // sb.union(sa)
    let sa = sa_orig.clone();
    sb.union(&sa);
    expect_equal(&sb, &m_union, "sb.union(sa)");
    assert!(sa_orig == sa, "sa must not change after sb.union(sa)");

    // sa.union_may_own(sb)
    let mut sa = sa_orig.clone();
    let sb = sb_orig.clone();
    sa.union_may_own(sb);
    expect_equal(&sa, &m_union, "sa.union_may_own(sb)");

    // sb.union_may_own(sa)
    let sa = sa_orig.clone();
    let mut sb = sb_orig.clone();
    sb.union_may_own(sa);
    expect_equal(&sb, &m_union, "sb.union_may_own(sa)");

    // sa.intersect(sb)
    let mut sa = sa_orig.clone();
    let mut sb = sb_orig.clone();
    sa.intersect(&sb);
    expect_equal(&sa, &m_intersect, "sa.intersect(sb)");
    assert!(sb_orig == sb, "sb must not change after sa.intersect(sb)");

    // sb.intersect(sa)
    let sa = sa_orig.clone();
    sb.intersect(&sa);
    expect_equal(&sb, &m_intersect, "sb.intersect(sa)");
    assert!(sa_orig == sa, "sa must not change after sb.intersect(sa)");

    // sa.subtract(sb)
    let mut sa = sa_orig.clone();
    let mut sb = sb_orig.clone();
    sa.subtract(&sb);
    expect_equal(&sa, &(&ma - &mb), "sa.subtract(sb)");
    assert!(sb_orig == sb, "sb must not change after sa.subtract(sb)");

    // sb.subtract(sa)
    let sa = sa_orig.clone();
    sb.subtract(&sa);
    expect_equal(&sb, &(&mb - &ma), "sb.subtract(sa)");
    assert!(sa_orig == sa, "sa must not change after sb.subtract(sa)");
}

#[test]
fn set_ops() {
    let f = check_set_ops;
    f(&[], &[]);
    f(&[1], &[]);
    f(&[1, 2, 3], &[]);
    f(&[1, 2, 3, 1 << 16, 1 << 32, 2 << 32], &[]);
    f(&[1], &[1]);
    f(&[0], &[1 << 16]);
    f(&[1], &[1 << 16]);
    f(&[1], &[4 << 16]);
    f(&[1], &[1 << 32]);
    f(&[1], &[1 << 32, 2 << 32]);
    f(&[1], &[2 << 32]);
    f(&[1, (1 << 16) - 1], &[1 << 16]);
    f(&[0, (1 << 16) - 1], &[1 << 16, (1 << 16) - 1]);
    f(&[0, (1 << 16) - 1], &[1 << 16, (1 << 16) - 1, 2 << 16, 8 << 16]);
    f(&[0], &[1 << 16, (1 << 16) - 1, 2 << 16, 8 << 16]);
    f(&[0, 2 << 16], &[1 << 16]);
    f(&[0, 2 << 16], &[1 << 16, 3 << 16]);
    f(&[0, 2 << 16], &[1 << 16, 2 << 16]);
    f(&[0, 2 << 16], &[1 << 16, 2 << 16, 3 << 16]);
    f(&[0, 2 << 32], &[1 << 32]);
    f(&[0, 2 << 32], &[1 << 32, 3 << 32]);
    f(&[0, 2 << 32], &[1 << 32, 2 << 32]);
    f(&[0, 2 << 32], &[1 << 32, 2 << 32, 3 << 32]);

    let mut a: Vec<u64> = (0..100).collect();
    let mut b: Vec<u64> = (1 << 16..(1 << 16) + 1000).collect();
    f(&a, &b);

    a.extend((1 << 16) - 100..(1 << 16) + 100);
    b.extend(1u64 << 32..(1 << 32) + (1 << 16) + 200);
    f(&a, &b);

    let mut r = StdRng::seed_from_u64(1);
    for _ in 0..10 {
        let mut a = Vec::new();
        let mut b = Vec::new();
        for _ in 0..1000 {
            a.push(r.random_range(0..1_000_000));
            b.push(r.random_range(0..1_000_000));
        }
        f(&a, &b);
    }
}

#[test]
fn set_basic_ops() {
    for items_count in [1, 2, 3, 4, 5, 6, 100, 1000, 10_000, 100_000, 1_000_000] {
        check_set_basic_ops(items_count);
    }
}

fn check_set_basic_ops(items_count: u64) {
    let mut s = Set::new();
    let offset = vm_runtime::clock::now_nanos() as u64;

    // Operations on an empty set.
    {
        let empty = Set::default();
        assert!(!empty.has(123));
        assert_eq!(empty.len(), 0);
        assert_eq!(items(&empty), Vec::<u64>::new());
        let mut buf = vec![1, 2, 3];
        empty.append_to(&mut buf);
        assert_eq!(buf, [1, 2, 3]);
        let mut copy = empty.clone();
        assert_eq!(copy.len(), 0);
        copy.add(123);
        assert_eq!(copy.len(), 1);
        copy.add(123);
        assert_eq!(copy.len(), 1);
        assert!(copy.has(123));
        copy.del(123);
        assert_eq!(copy.len(), 0);
        copy.del(123);
        assert_eq!(copy.len(), 0);
    }

    // Forward add
    let items_count = (items_count / 2) * 2;
    let n = items_count as usize;
    for i in 0..items_count / 2 {
        s.add(i + offset);
    }
    assert_eq!(s.len(), n / 2);
    assert!(s.size_bytes() > 0);

    // Backward add
    for i in 0..items_count / 2 {
        s.add(items_count - i - 1 + offset);
    }
    assert_eq!(s.len(), n);

    // Repeated add
    for i in 0..items_count / 2 {
        s.add(i + offset);
    }
    assert_eq!(s.len(), n);

    for i in 0..items_count {
        assert!(s.has(i + offset), "missing bit {}", i + offset);
    }
    for i in items_count..2 * items_count {
        assert!(!s.has(i + offset), "unexpected bit found: {}", i + offset);
    }

    // Clone and equality
    let s_copy = s.clone();
    assert_eq!(s_copy.len(), n);
    for i in 0..items_count {
        assert!(s_copy.has(i + offset), "missing bit {} on s_copy", i + offset);
    }
    assert!(s_copy == s);
    assert!(s == s_copy);
    if !s.is_empty() {
        assert!(s != Set::new());
        let mut s_new = s.clone();
        s_new.del(offset);
        assert!(s_new != s);
        assert!(s != s_new);
        s_new.add(offset - 123);
        assert!(s_new != s);
        assert!(s != s_new);
    }

    // append_to
    let mut a = items(&s);
    assert_eq!(a.len(), n);
    assert!(a.is_sorted(), "unsorted result returned from append_to");
    let m: HashSet<u64> = a.iter().copied().collect();
    for i in 0..items_count {
        assert!(m.contains(&(i + offset)), "missing bit {} in the exported bits", i + offset);
    }

    // for_each
    {
        let mut s = Set::new();
        let mut m = HashSet::new();
        for i in 0..items_count {
            s.add(i + offset);
            m.insert(i + offset);
        }
        s.for_each(|part| {
            for v in part {
                assert!(m.remove(v), "unexpected value v={v} passed to for_each");
            }
            true
        });
        assert_eq!(m.len(), 0, "for_each didn't visit all the items");

        let mut calls = 0;
        s.for_each(|_| {
            calls += 1;
            false
        });
        if items_count > 0 {
            assert_eq!(calls, 1);
        }

        Set::new().for_each(|_| panic!("callback shouldn't be called on empty set"));
    }

    const UNION_OFFSET: u64 = 12345;
    let expected_union = if items_count > UNION_OFFSET { n + UNION_OFFSET as usize } else { 2 * n };
    let pair = |shift: u64| {
        let (mut s1, mut s2) = (Set::new(), Set::new());
        for i in 0..items_count {
            s1.add(i + offset);
            s2.add(i + offset + shift);
        }
        (s1, s2)
    };

    // Union
    {
        let (mut s1, s2) = pair(UNION_OFFSET);
        s1.union(&s2);
        assert_eq!(s1.len(), expected_union);

        // Union on empty set.
        let mut s3 = Set::new();
        s3.union(&s1);
        assert_eq!(s3.len(), s1.len());
        let expected = s3.len();
        s3.union(&Set::new());
        assert_eq!(s3.len(), expected);
    }

    // union_may_own
    {
        let (mut s1, s2) = pair(UNION_OFFSET);
        s1.union_may_own(s2);
        assert_eq!(s1.len(), expected_union);

        let mut s3 = Set::new();
        let expected = s1.len();
        s3.union_may_own(s1);
        assert_eq!(s3.len(), expected);
        s3.union_may_own(Set::new());
        assert_eq!(s3.len(), expected);
    }

    // Intersect
    {
        let mut last = None;
        for intersect_offset in [123, 12345, (1 << 32) + 4343] {
            let (s1, mut s2) = pair(intersect_offset);
            let expected = items_count.saturating_sub(intersect_offset) as usize;
            let mut s1_copy = s1.clone();
            s1_copy.intersect(&s2);
            assert_eq!(s1_copy.len(), expected, "after s1.intersect(s2)");
            s2.intersect(&s1);
            assert_eq!(s2.len(), expected, "after s2.intersect(s1)");
            last = Some((s1, s2));
        }
        let (s1, mut s2) = last.unwrap();

        // Intersect with an empty set.
        s2.intersect(&Set::new());
        assert_eq!(s2.len(), 0);
        let mut s4 = Set::new();
        s4.intersect(&s1);
        assert_eq!(s4.len(), 0);
    }

    // Subtract
    {
        const SUBTRACT_OFFSET: u64 = 12345;
        let (mut s1, s2) = pair(SUBTRACT_OFFSET);
        s1.subtract(&s2);
        assert_eq!(s1.len(), items_count.min(SUBTRACT_OFFSET) as usize);

        let mut s3 = Set::new();
        s3.subtract(&s2);
        assert_eq!(s3.len(), 0);
    }

    // Del
    let deleted = items_count / 2..items_count - items_count / 4;
    let mut items_deleted = 0;
    for i in deleted.clone() {
        s.del(i + offset);
        items_deleted += 1;
    }
    assert_eq!(s.len(), n - items_deleted);
    a.clear();
    s.append_to(&mut a);
    assert_eq!(a.len(), n - items_deleted);
    let m: HashSet<u64> = a.iter().copied().collect();
    for i in 0..items_count {
        assert_eq!(m.contains(&(i + offset)), !deleted.contains(&i), "bit {} after deleting", i + offset);
    }

    // Del of non-existing items
    for i in deleted {
        s.del(i + offset);
        s.del(i + offset);
        s.del(i + offset + items_count);
    }
    assert_eq!(s.len(), n - items_deleted);

    // s_copy has the original data
    assert_eq!(s_copy.len(), n);
    for i in 0..items_count {
        assert!(s_copy.has(i + offset), "missing bit {} on s_copy", i + offset);
    }
}

#[test]
fn set_sparse_items() {
    for items_count in [100, 1000, 10_000] {
        check_set_sparse_items(items_count);
    }
}

fn check_set_sparse_items(items_count: u64) {
    let mut r = StdRng::seed_from_u64(1);
    let mut s = Set::new();
    let mut m = HashSet::new();
    for _ in 0..items_count {
        let x: u64 = r.random();
        s.add(x);
        m.insert(x);
    }
    assert_eq!(s.len(), m.len());
    assert!(s.size_bytes() > 0);

    for &x in &m {
        assert!(s.has(x), "missing item {x}");
    }
    for x in (0..items_count).filter(|x| !m.contains(x)) {
        assert!(!s.has(x), "unexpected item found {x}");
    }

    let s_copy = s.clone();
    assert_eq!(s_copy.len(), m.len());
    for &x in &m {
        assert!(s_copy.has(x), "missing item {x} on s_copy");
    }

    let mut a = items(&s);
    assert_eq!(a.len(), m.len());
    assert!(a.is_sorted(), "unsorted result returned from append_to");
    for x in &a {
        assert!(m.contains(x), "unexpected item found in append_to result: {x}");
    }

    for &x in &m {
        s.del(x);
        s.del(x);
        s.del(x.wrapping_add(1));
        s.del(x.wrapping_sub(1));
    }
    assert_eq!(s.len(), 0);
    a.clear();
    s.append_to(&mut a);
    assert_eq!(a.len(), 0);

    assert_eq!(s_copy.len(), m.len());
    for &x in &m {
        assert!(s_copy.has(x), "missing item {x} on s_copy after del");
    }
}

#[test]
fn add_multi() {
    let f = |a: &[u64]| {
        let mut s1 = Set::new();
        s1.add_multi(a);
        let s2 = set_of(a);
        assert_eq!(s1.len(), s2.len());
        for &x in a {
            assert!(s1.has(x), "missing item {x} in the set");
        }
        assert_eq!(items(&s1), items(&s2));

        // Remove and add again all the items via add_multi().
        for &x in a {
            s1.del(x);
        }
        assert_eq!(s1.len(), 0);
        s1.add_multi(a);
        assert_eq!(s1.len(), s2.len());
        for &x in a {
            assert!(s1.has(x), "missing item {x} in the reused set");
        }
        assert_eq!(items(&s1), items(&s2));
    };
    f(&[]);
    f(&[1]);
    f(&[0, 1, 2, 3, 4, 5]);
    f(&[0, 1 << 16, 2 << 16, (2 << 16) + 1]);
    f(&[0, 1 << 16, 2 << 16, (2 << 16) + 1, 1 << 32, 2 << 32, (2 << 32) + 1]);
    f(&(0..32000).collect::<Vec<_>>());
    f(&(1 << 16..(1 << 16) + 32000).collect::<Vec<_>>());
    f(&(1 << 32..(1 << 32) + 100_000).collect::<Vec<_>>());
}

#[test]
fn subtract() {
    let f = |a: &mut Set, b: &Set, want: &Set| {
        let b_before = items(b);
        a.subtract(b);
        assert_eq!(items(a), items(want), "unexpected a set");
        assert_eq!(items(b), b_before, "unexpected b set");
    };
    let s = |start: u64, end: u64, se: &[(u64, u64)]| {
        let mut s = Set::new();
        for &(start, end) in std::iter::once(&(start, end)).chain(se) {
            for i in start..=end {
                s.add(i);
            }
        }
        s
    };

    // no overlap, a before b, len(a) > len(b)
    f(&mut s(1, 500_000, &[]), &s(500_001, 600_000, &[]), &s(1, 500_000, &[]));
    // no overlap, a after b, len(a) > len(b)
    f(&mut s(500_001, 1_000_000, &[]), &s(400_000, 500_000, &[]), &s(500_001, 1_000_000, &[]));
    // no overlap, a before b, len(a) < len(b)
    f(&mut s(400_000, 500_000, &[]), &s(500_001, 1_000_000, &[]), &s(400_000, 500_000, &[]));
    // no overlap, a after b, len(a) < len(b)
    f(&mut s(500_001, 600_000, &[]), &s(1, 500_000, &[]), &s(500_001, 600_000, &[]));
    // overlap on the left side, len(a) > len(b)
    f(&mut s(500_000, 1_000_000, &[]), &s(400_000, 600_000, &[]), &s(600_001, 1_000_000, &[]));
    // overlap on the right side, len(a) > len(b)
    f(&mut s(1, 500_000, &[]), &s(400_001, 600_000, &[]), &s(1, 400_000, &[]));
    // overlap on the left side, len(a) < len(b)
    f(&mut s(400_000, 600_000, &[]), &s(500_001, 1_000_000, &[]), &s(400_000, 500_000, &[]));
    // overlap on the right side, len(a) < len(b)
    f(&mut s(400_000, 600_000, &[]), &s(1, 500_000, &[]), &s(500_001, 600_000, &[]));
    // same
    f(&mut s(1, 500_000, &[]), &s(1, 500_000, &[]), &Set::new());
    // b is a subset of a
    f(&mut s(1, 500_000, &[]), &s(100_001, 400_000, &[]), &s(1, 100_000, &[(400_001, 500_000)]));
    // a is a subset of b
    f(&mut s(100_001, 400_000, &[]), &s(1, 500_000, &[]), &Set::new());
    // a with intervals
    f(
        &mut s(1, 200_000, &[(400_000, 500_000)]),
        &s(150_001, 450_000, &[]),
        &s(1, 150_000, &[(450_001, 500_000)]),
    );
    // b with intervals
    f(
        &mut s(1, 500_000, &[]),
        &s(200_001, 300_000, &[(400_001, 500_000)]),
        &s(1, 200_000, &[(300_001, 400_000)]),
    );

    // subtract more than once.
    let mut a = s(1, 500_000, &[]);
    let b1 = s(100_001, 200_000, &[]);
    let want1 = s(1, 100_000, &[(200_001, 500_000)]);
    let b2 = s(300_001, 400_000, &[]);
    let want2 = s(1, 100_000, &[(200_001, 300_000), (400_001, 500_000)]);
    f(&mut a, &b1, &want1);
    f(&mut a, &b2, &want2);
}

fn marshaled(n: u64, prefix: &[u8]) -> Vec<u8> {
    let mut want = prefix.to_vec();
    want.extend_from_slice(&n.to_be_bytes());
    for i in 0..n {
        want.extend_from_slice(&i.to_be_bytes());
    }
    want
}

#[test]
fn unmarshal() {
    let n = 100_000;
    let mut src = marshaled(n, &[]);
    src.extend_from_slice(&[0; 10]);
    let want = set_of(&(0..n).collect::<Vec<_>>());

    let (got, tail) = Set::unmarshal(&src).unwrap();
    assert!(got == want, "unexpected set");
    assert_eq!(tail, [0; 10]);
}

#[test]
fn unmarshal_zero_len_set() {
    let (got, tail) = Set::unmarshal(&[0; 8]).unwrap();
    assert!(got == Set::new());
    assert_eq!(tail, [0u8; 0]);
}

#[test]
fn unmarshal_too_short_to_include_set_len() {
    // The set length occupies 8 bytes.
    assert!(Set::unmarshal(&[0; 7]).is_err());
}

#[test]
fn unmarshal_num_elements_less_than_len() {
    let n: u64 = 10;
    let mut src = vec![0; n as usize * 8]; // contains only 9 elements instead of 10.
    src[..8].copy_from_slice(&n.to_be_bytes());
    for i in 0..n - 1 {
        let at = (i as usize + 1) * 8;
        src[at..at + 8].copy_from_slice(&i.to_be_bytes());
    }
    assert!(Set::unmarshal(&src).is_err());
}

#[test]
fn marshal_empty_dst() {
    let n = 100_000;
    let s = set_of(&(0..n).collect::<Vec<_>>());
    let mut got = Vec::new();
    s.marshal(&mut got);
    assert!(got == marshaled(n, &[]), "unexpected bytes");
}

#[test]
fn marshal_non_empty_dst() {
    let n = 100_000;
    let prefix: Vec<u8> = (0..10).collect();
    let s = set_of(&(0..n).collect::<Vec<_>>());
    let mut got = prefix.clone();
    s.marshal(&mut got);
    assert!(got == marshaled(n, &prefix), "unexpected bytes");
}
