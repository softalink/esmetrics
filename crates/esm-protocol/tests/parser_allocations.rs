//! Parsing and relabeling reuse their arrays instead of allocating per item. The allocator
//! counts the whole process, so this test has its own binary.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use esm_protocol::prompb::Label;
use esm_protocol::promrelabel::parse_relabel_configs_data;
use esm_protocol::protoparser::{vmimport, zabbixconnector};

struct Counting;
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: defers to the system allocator, only counting the calls.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, SeqCst);
        // SAFETY: the caller's contract is passed on.
        unsafe { System.alloc(l) }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        // SAFETY: the caller's contract is passed on.
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn allocations(f: impl FnOnce()) -> usize {
    let before = ALLOCATIONS.load(SeqCst);
    f();
    ALLOCATIONS.load(SeqCst) - before
}

/// One test, so nothing else allocates while counting.
#[test]
fn steady_state_allocations() {
    let line = r#"{"metric":{"__name__":"cpu","host":"h0","os":"linux"},"values":[0,1,2,3,4,5,6,7,8,9],"timestamps":[1,2,3,4,5,6,7,8,9,10]}"#;
    let block = format!("{line}\n").repeat(100);
    let mut rows = vmimport::Rows::default();
    let mut parse = || {
        let mut r: vmimport::Rows = std::mem::take(&mut rows).recycle();
        r.unmarshal(block.as_bytes());
        assert_eq!((r.len(), r.samples_len()), (100, 1000));
        rows = r.recycle();
    };
    (0..3).for_each(|_| parse());
    assert_eq!(allocations(parse), 0, "vmimport");

    let line = r#"{"host":{"host":"h1","name":"n1"},"groups":["g1"],"item_tags":[{"tag":"t1","value":"v1"},{"tag":"t2","value":"v2"}],"name":"in1","clock":1712417868,"ns":425677241,"value":1,"type":0}"#;
    let block = format!("{line}\n").repeat(100);
    let options = zabbixconnector::Options { add_groups_value: "1".into(), ..Default::default() };
    let mut rows = zabbixconnector::Rows::default();
    let mut scratch = Vec::new();
    let mut parse = || {
        let mut r: zabbixconnector::Rows = std::mem::take(&mut rows).recycle();
        r.unmarshal(block.as_bytes(), &mut scratch, &options);
        assert_eq!(r.len(), 100);
        assert_eq!(r.iter().map(|row| row.tags.len()).sum::<usize>(), 600);
        rows = r.recycle();
    };
    (0..3).for_each(|_| parse());
    assert_eq!(allocations(parse), 0, "zabbixconnector");

    // Renaming a label by its prefix shares the bytes, as Go shares strings.
    let pcs = parse_relabel_configs_data(b"- action: labelmap\n  regex: \"service_(.+)\"").unwrap();
    let mut labels: Vec<Label> = Vec::with_capacity(8);
    let mut apply = || {
        labels.clear();
        labels.extend([Label::new("service_version", "1"), Label::new("os", "linux")]);
        pcs.apply(&mut labels, 0);
        assert_eq!(labels.last(), Some(&Label::new("version", "1")));
    };
    apply();
    assert_eq!(allocations(apply), 0, "labelmap");

    // A cached replacement only allocates the new label.
    let config = "- source_labels: [host]\n  regex: \"host_(.*)\"\n  target_label: h\n  replacement: \"x-$1\"";
    let pcs = parse_relabel_configs_data(config.as_bytes()).unwrap();
    let mut apply = || {
        labels.clear();
        labels.push(Label::new("host", "host_1"));
        pcs.apply(&mut labels, 0);
        assert_eq!(labels.last(), Some(&Label::new("h", "x-1")));
    };
    apply();
    let n = allocations(apply);
    assert!(n <= 2, "replace: {n} allocations");
}
