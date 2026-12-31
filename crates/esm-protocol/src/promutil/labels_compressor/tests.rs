use super::*;
use crate::promutil::Labels;

fn labels(pairs: &[(&str, &str)]) -> Vec<Label<'static>> {
    pairs.iter().map(|&(n, v)| Label::owned(n, v)).collect()
}

fn labels_to_string(labels: &[Label<'static>]) -> String {
    Labels { labels: labels.to_vec() }.to_string()
}

fn compress(lc: &LabelsCompressor, l: &[Label]) -> Vec<u8> {
    let mut dst = Vec::new();
    lc.compress(&mut dst, l);
    dst
}

fn decompress(lc: &LabelsCompressor, data: &[u8]) -> Vec<Label<'static>> {
    let mut dst = Vec::new();
    lc.decompress(&mut dst, data);
    dst
}

#[test]
fn labels_compressor_serial() {
    let lc = LabelsCompressor::default();
    let f = |l: &[(&str, &str)]| {
        let l = labels(l);
        let result = decompress(&lc, &compress(&lc, &l));
        assert_eq!(labels_to_string(&result), labels_to_string(&l));
        if !l.is_empty() {
            assert!(lc.size_bytes() > 0);
            assert!(lc.items_count() > 0);
        }
    };
    // empty labels
    f(&[]);
    // non-empty labels
    f(&[("instance", "12345.4342.342.3"), ("job", "kube-pod-12323")]);
    f(&[("instance", "12345.4342.342.3"), ("job", "kube-pod-12323"), ("pod", "foo-bar-baz")]);
}

#[test]
fn labels_compressor_concurrent() {
    let lc = LabelsCompressor::default();
    let expect = Mutex::new(HashMap::new());
    std::thread::scope(|scope| {
        for _ in 0..5 {
            scope.spawn(|| {
                for n in 0..100 {
                    let l: Vec<Label> =
                        (0..20).map(|j| Label::owned(format!("label_{j}"), format!("value_{n}_{j}"))).collect();
                    let data = compress(&lc, &l);
                    let prev = expect.lock().entry(n).or_insert_with(|| data.clone()).clone();
                    assert_eq!(data, prev, "unexpected compress result at series/{n}");
                    assert_eq!(labels_to_string(&decompress(&lc, &data)), labels_to_string(&l));
                }
            });
        }
    });
    assert!(lc.size_bytes() > 0);
    assert!(lc.items_count() > 0);
}

/// Mocks a compress call running in a specific order with cleanup calls, to simulate the
/// lifecycle of stable, unused and in-flight labels over cleanups.
#[test]
fn labels_compressor_cleanup() {
    let lc = LabelsCompressor::default();
    let stable = labels(&[("job", "stable"), ("instance", "stable")]);
    let unused = labels(&[("pod", "unused")]);
    let in_flight = labels(&[("pod", "in-flight")]);

    let stable_key = compress(&lc, &stable);
    let unused_key = compress(&lc, &unused);
    let in_flight_key = compress(&lc, &in_flight);

    let must_decompress = |key: &[u8], want: &[Label<'static>]| {
        assert_eq!(labels_to_string(&decompress(&lc, key)), labels_to_string(want));
    };
    let cleanup_and_use_stable = || {
        lc.cleanup();
        assert_eq!(compress(&lc, &stable), stable_key, "key change for the label used between cleanups");
        must_decompress(&stable_key, &stable);
    };
    let must_items_count = |n: u64| assert_eq!(lc.items_count(), n);

    // cleanup 1: the unused and in-flight labels become idle.
    cleanup_and_use_stable();
    must_decompress(&unused_key, &unused);
    must_decompress(&in_flight_key, &in_flight);
    must_items_count(4);

    // between cleanups 1 and 2: a compress call loads the entry of the in-flight label, but doesn't use it yet.
    let e = lc.load_entry(&in_flight[0]).expect("missing in-flight label");

    // cleanup 2: both the unused and in-flight labels are dropped and their idxs are freed.
    cleanup_and_use_stable();
    must_items_count(2);

    // the call continues, sees the dropped entry, so it stores the in-flight label again.
    assert!(!e.use_(), "expecting the dropped entry cannot be used");
    let is_freed_key = |key: &[u8]| key == unused_key || key == in_flight_key;
    let new_in_flight_key = compress(&lc, &in_flight);
    assert!(is_freed_key(&new_in_flight_key), "expecting the in-flight label to re-use a freed idx");
    must_decompress(&new_in_flight_key, &in_flight);
    must_items_count(3);

    // deleting the dropped entry must keep the new entry.
    lc.delete_entry(&in_flight[0], &e);
    assert_eq!(compress(&lc, &in_flight), new_in_flight_key);
    must_items_count(3);

    // a new label re-uses the other freed idx.
    let new_label = labels(&[("pod", "new")]);
    let new_key = compress(&lc, &new_label);
    assert!(is_freed_key(&new_key) && new_key != new_in_flight_key);
    must_decompress(&new_key, &new_label);
    must_items_count(4);

    // the dropped unused label gets a new idx, since there are no freed idxs left.
    assert!(!is_freed_key(&compress(&lc, &unused)), "expecting a new idx for the dropped unused label");
    must_decompress(&stable_key, &stable);
    must_decompress(&new_in_flight_key, &in_flight);
    must_decompress(&new_key, &new_label);
    must_items_count(5);
}

/// Concurrent compress calls get the same key for a new label while a cleanup runs.
#[test]
fn labels_compressor_cleanup_same_key() {
    const WORKERS: usize = 4;
    const ROUNDS: usize = 10_000;
    let lc = LabelsCompressor::default();
    for i in 0..ROUNDS {
        let l = labels(&[("pod", &format!("pod-{i}"))]);
        let barrier = std::sync::Barrier::new(WORKERS + 1);
        let keys: Vec<Vec<u8>> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..WORKERS)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        compress(&lc, &l)
                    })
                })
                .collect();
            barrier.wait();
            lc.cleanup();
            workers.into_iter().map(|w| w.join().unwrap()).collect()
        });
        assert!(keys.iter().all(|k| *k == keys[0]), "round {i}: different keys for the same label");
    }
}
