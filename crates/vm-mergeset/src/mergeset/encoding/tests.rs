use super::*;
use crate::mergeset::testutil::Rand;

#[test]
fn common_prefix_len() {
    let f = |a: &str, b: &str, want: usize| {
        assert_eq!(super::common_prefix_len(a.as_bytes(), b.as_bytes()), want, "a={a:?}, b={b:?}");
    };
    f("", "", 0);
    f("a", "", 0);
    f("", "a", 0);
    f("a", "a", 1);
    f("abc", "xy", 0);
    f("abc", "abd", 2);
    f("01234567", "01234567", 8);
    f("01234567", "012345678", 8);
    f("012345679", "012345678", 8);
    f("01234569", "012345678", 7);
    f("01234569", "01234568", 7);
}

/// Adds the items returned by `next` until the block is full.
fn fill(ib: &mut InmemoryBlock, count: usize, mut next: impl FnMut(usize) -> Vec<u8>) -> (Vec<Vec<u8>>, usize) {
    let mut items = Vec::new();
    let mut total_len = 0;
    ib.reset();
    for i in 0..count {
        let s = next(i);
        if !ib.add(&s) {
            break;
        }
        total_len += s.len();
        items.push(s);
    }
    (items, total_len)
}

fn check(ib: &InmemoryBlock, items: &[Vec<u8>], total_len: usize) {
    assert_eq!(ib.items.len(), items.len(), "unexpected number of items");
    assert_eq!(ib.data.len(), total_len, "unexpected ib.data len");
    for (j, item) in items.iter().enumerate() {
        assert_eq!(hex_upper(ib.item(j)), hex_upper(item), "unexpected item at index {j} out of {}", items.len());
    }
}

#[test]
fn inmemory_block_add() {
    let mut r = Rand::new(1);
    let mut ib = InmemoryBlock::default();
    for i in 0..30 {
        let (items, total_len) = fill(&mut ib, i * 100 + 1, |_| r.bytes());
        check(&ib, &items, total_len);
    }
}

#[test]
fn inmemory_block_sort() {
    let mut r = Rand::new(1);
    let mut ib = InmemoryBlock::default();
    for _ in 0..100 {
        let count = r.intn(1500);
        let (mut items, total_len) = fill(&mut ib, count, |_| r.bytes());
        ib.sort_items();
        items.sort_unstable();
        check(&ib, &items, total_len);
    }
}

#[test]
fn inmemory_block_marshal_unmarshal() {
    let mut r = Rand::new(1);
    let (mut ib, mut ib2) = (InmemoryBlock::default(), InmemoryBlock::default());
    let mut sb = StorageBlock::default();
    for i in (0..1000).step_by(10) {
        let items_count = 2 * (r.intn(i + 1) + 1);
        let (mut items, total_len) = fill(&mut ib, items_count, |j| {
            let s = r.bytes();
            if j % 2 == 0 { [b"prefix ", s.as_slice()].concat() } else { s }
        });

        // Marshal ib.
        items.sort_unstable();
        ib.sort_items();
        let mt = ib.marshal_sorted_data(&mut sb, 0);
        assert_eq!(ib.items.len(), items.len());
        let first_item = ib.item(0);
        assert_eq!(first_item, items[0], "unexpected the first item");
        assert_eq!(MarshalType::try_from(mt as u8).unwrap(), mt);

        // Unmarshal ib.
        ib2.unmarshal_data(&sb, first_item, &ib.common_prefix, items.len() as u32, mt).unwrap();
        check(&ib2, &items, total_len);
        assert!(ib2.is_sorted());
    }
}

/// Blocks for which every branch of the encoder is used.
fn sample_blocks() -> Vec<InmemoryBlock> {
    let block = |items: Vec<Vec<u8>>| {
        let mut ib = InmemoryBlock::default();
        assert!(items.iter().all(|item| ib.add(item)));
        ib.sort_items();
        ib
    };
    vec![
        block((0..500).map(|i| format!("common prefix {i} some tail").into_bytes()).collect()),
        block((0..500).map(|i| format!("{i}").into_bytes()).collect()),
        block(vec![b"foo".to_vec(), b"foobar".to_vec()]),
        block(vec![vec![0], vec![0], vec![0, 0], vec![0, 0, 1]]),
    ]
}

#[test]
fn unmarshal_corrupted_data_returns_error() {
    let mut decoded = InmemoryBlock::default();
    for mut ib in sample_blocks() {
        let mut sb = StorageBlock::default();
        let mt = ib.marshal_sorted_data(&mut sb, 1);
        let n = ib.items.len() as u32;
        let (first, cp) = (ib.item(0).to_vec(), ib.common_prefix.clone());
        let mut unmarshal =
            |sb: &StorageBlock, first: &[u8], n: u32| decoded.unmarshal_data(sb, first, &cp, n, mt).is_ok();
        assert!(unmarshal(&sb, &first, n));
        assert!(!unmarshal(&sb, &first, n + 1));
        assert!(!unmarshal(&sb, &first, u32::MAX));
        assert!(!unmarshal(&sb, &first, n - 1));
        // The first item is bigger than all the others.
        assert!(!unmarshal(&sb, &[cp.as_slice(), b"\xff\xff"].concat(), n));
        for (items_skip, lens_skip) in [(1, 0), (0, 1)] {
            let items_data = sb.items_data[items_skip..].to_vec();
            let lens_data = sb.lens_data[lens_skip..].to_vec();
            assert!(!unmarshal(&StorageBlock { items_data, lens_data }, &first, n));
        }
    }
}
