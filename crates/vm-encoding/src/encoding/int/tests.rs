use super::*;
use std::fmt::Debug;

/// Checks that `marshal` appends `size` bytes to `dst`, and `unmarshal` restores the original value.
fn check_fixed<T: Copy + PartialEq + Debug>(
    v: T,
    size: usize,
    marshal: fn(&mut Vec<u8>, T),
    unmarshal: fn(&[u8]) -> T,
) {
    let mut b = vec![];
    marshal(&mut b, v);
    assert_eq!(b.len(), size, "v={v:?}");
    assert_eq!(unmarshal(&b), v, "b={b:?}");
    let mut b1 = vec![1, 2, 3];
    marshal(&mut b1, v);
    assert_eq!(b1[..3], [1, 2, 3], "v={v:?}");
    assert_eq!(b1[3..], b, "v={v:?}");
}

fn check_var<T: Copy + PartialEq + Debug>(
    v: T,
    marshal: fn(&mut Vec<u8>, T),
    unmarshal: fn(&[u8]) -> Option<(T, usize)>,
) {
    let mut b = vec![];
    marshal(&mut b, v);
    assert_eq!(unmarshal(&b), Some((v, b.len())), "b={b:?}");
    assert_eq!(unmarshal(&b[..b.len() - 1]), None, "b={b:?}");
    let mut b1 = vec![1, 2, 3];
    marshal(&mut b1, v);
    assert_eq!(b1[..3], [1, 2, 3], "v={v:?}");
    assert_eq!(b1[3..], b, "v={v:?}");
}

#[test]
fn marshal_unmarshal_uint16() {
    let f = |u| check_fixed(u, 2, marshal_uint16, unmarshal_uint16);
    [0, 1, u16::MAX, (1 << 15) + 1, (1 << 15) - 1, (1 << 15)].into_iter().for_each(f);
    (0..10_000).for_each(f);
}

#[test]
fn marshal_unmarshal_uint32() {
    let f = |u| check_fixed(u, 4, marshal_uint32, unmarshal_uint32);
    [0, 1, u32::MAX, (1 << 31) + 1, (1 << 31) - 1, (1 << 31)].into_iter().for_each(f);
    (0..10_000).for_each(f);
}

#[test]
fn marshal_unmarshal_uint64() {
    let f = |u| check_fixed(u, 8, marshal_uint64, unmarshal_uint64);
    [0, 1, u64::MAX, (1 << 63) + 1, (1 << 63) - 1, (1 << 63)].into_iter().for_each(f);
    (0..10_000).for_each(f);
}

#[test]
fn marshal_unmarshal_int16() {
    let f = |v| check_fixed(v, 2, marshal_int16, unmarshal_int16);
    [0, 1, -1, i16::MIN, i16::MIN + 1, i16::MAX].into_iter().for_each(f);
    (0..10_000).for_each(|i| [i, -i].into_iter().for_each(f));
}

#[test]
fn marshal_unmarshal_int64() {
    let f = |v| check_fixed(v, 8, marshal_int64, unmarshal_int64);
    [0, 1, -1, i64::MIN, i64::MIN + 1, i64::MAX].into_iter().for_each(f);
    (0..10_000).for_each(|i| [i, -i].into_iter().for_each(f));
}

#[test]
fn marshal_unmarshal_var_int64() {
    let f = |v| check_var(v, marshal_var_int64, unmarshal_var_int64);
    [
        0,
        1,
        -1,
        (1 << 6) - 1,
        -(1 << 6) + 1,
        (1 << 6),
        -(1 << 6),
        (1 << 13) - 1,
        -(1 << 13) + 1,
        (1 << 13),
        (1 << 13) + 1,
        -(1 << 13),
        i64::MIN,
        i64::MIN + 1,
        i64::MAX,
    ]
    .into_iter()
    .for_each(f);
    for i in 0..10_000i64 {
        for shift in [0, 8, 16, 23, 33, 35, 43, 53] {
            f(i << shift);
            f(-i << shift);
        }
    }
}

#[test]
fn marshal_unmarshal_var_uint64() {
    let f = |u| check_var(u, marshal_var_uint64, unmarshal_var_uint64);
    [0, 1, (1 << 63) - 1].into_iter().for_each(f);
    [(1 << 6) - 1, (1 << 6), (1 << 13) - 1, (1 << 13), (1 << 13) + 1]
        .into_iter()
        .for_each(|v| check_var(v, marshal_var_int64, unmarshal_var_int64));
    for i in 0..1024u64 {
        for shift in [0, 8, 16, 23, 33, 35, 41, 49, 54] {
            f(i << shift);
        }
    }
}

#[test]
fn unmarshal_bytes_overflow() {
    let poison_varint = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01];
    assert_eq!(unmarshal_bytes(&poison_varint), None);
}

#[test]
fn marshal_unmarshal_bytes() {
    fn f(s: &str) {
        let mut b = vec![];
        marshal_bytes(&mut b, s.as_bytes());
        assert_eq!(unmarshal_bytes(&b), Some((s.as_bytes(), b.len())));
        let mut b1 = b"abcde".to_vec();
        marshal_bytes(&mut b1, s.as_bytes());
        assert_eq!(&b1[..5], b"abcde");
        assert_eq!(b1[5..], b);
    }
    ["", "x", "xy"].into_iter().for_each(f);
    let mut s = String::new();
    for i in 0..100 {
        s += &format!(" {i} ");
        f(&s);
    }
}

#[test]
fn marshal_unmarshal_bool() {
    check_fixed(true, 1, marshal_bool, unmarshal_bool);
    check_fixed(false, 1, marshal_bool, unmarshal_bool);
}

#[test]
fn invalid_varints_are_rejected() {
    let mut src = [0xff; 11];
    assert_eq!(unmarshal_var_uint64(&src), None, "too long");
    src[9] = 2;
    assert_eq!(unmarshal_var_uint64(&src), None, "overflow");
    src[9] = 1;
    assert_eq!(unmarshal_var_uint64(&src), Some((u64::MAX, 10)));
    assert_eq!(unmarshal_var_uint64(&src[..9]), None, "too short");
    assert_eq!(unmarshal_var_uint64(&[]), None);
}
