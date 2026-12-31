//! `pendingseries_test.go`
use super::*;

/// Series with `labels_count` labels and one sample each.
fn new_test_write_request(series_count: usize, labels_count: usize) -> (Vec<Vec<Label<'static>>>, Vec<Sample>) {
    let labels = |i: usize| {
        (0..labels_count).map(|j| Label::owned(format!("label_{i}_{j}"), format!("value_{i}_{j}"))).collect()
    };
    let samples = (0..series_count).map(|i| Sample { value: i as f64, timestamp: 1000 * i as i64 }).collect();
    ((0..series_count).map(labels).collect(), samples)
}

fn timeseries<'a>(labels: &'a [Vec<Label<'static>>], samples: &'a [Sample]) -> Vec<TimeSeries<'a, 'a>> {
    let samples = samples.iter().map(std::slice::from_ref);
    labels.iter().zip(samples).map(|(labels, samples)| TimeSeries { labels, samples }).collect()
}

fn test_push_write_request(rows_count: usize, expected_block_len_prom: usize, expected_block_len_vm: usize) {
    let f = |is_vm_remote_write: bool, expected_block_len: usize, tolerance_prc: f64| {
        let (labels, samples) = new_test_write_request(rows_count, 20);
        let mut push_block_len = 0;
        let mut push_block = |block: &[u8]| {
            assert_eq!(push_block_len, 0, "BUG: push_block called multiple times; len(block)={}", block.len());
            push_block_len = block.len();
            true
        };
        assert!(try_push_write_request(&timeseries(&labels, &samples), &[], &mut push_block, is_vm_remote_write));
        let deviation = (push_block_len as f64 - expected_block_len as f64).abs() / expected_block_len as f64 * 100.0;
        assert!(
            deviation <= tolerance_prc,
            "unexpected block len for rows_count={rows_count}, is_vm_remote_write={is_vm_remote_write}; got {push_block_len} bytes; expecting {expected_block_len} bytes +- {tolerance_prc}%"
        );
    };
    // Check Prometheus remote write
    f(false, expected_block_len_prom, 3.0);
    // Check VictoriaMetrics remote write
    f(true, expected_block_len_vm, 15.0);
}

#[test]
fn push_write_request() {
    let rows_counts = [1, 10, 100, 1_000, 10_000];
    let expected_block_lens_prom = [216, 1848, 16424, 169882, 1757876];
    let expected_block_lens_vm = [138, 492, 3927, 34995, 288476];
    for ((rows_count, prom), vm) in rows_counts.into_iter().zip(expected_block_lens_prom).zip(expected_block_lens_vm) {
        test_push_write_request(rows_count, prom, vm);
    }
}

/// Returns the numbers of series, samples and metadata of all the blocks.
fn push_and_count(tss: &[TimeSeries<'_, '_>], metadata: &[MetricMetadata<'_>]) -> [Vec<usize>; 3] {
    let mut counts = [Vec::new(), Vec::new(), Vec::new()];
    let mut push_block = |block: &[u8]| {
        let mut data = Vec::new();
        snappy::decode(&mut data, block, 0).unwrap();
        let mut wr = esm_protocol::prompb::WriteRequest::default();
        wr.unmarshal_protobuf(&data).unwrap();
        counts[0].push(wr.timeseries().len());
        counts[1].push(wr.timeseries().map(|ts| ts.samples.len()).sum());
        counts[2].push(wr.metadata.len());
        true
    };
    assert!(try_push_write_request(tss, metadata, &mut push_block, false));
    counts
}

#[test]
fn split_big_requests() {
    const MB: usize = 1024 * 1024;
    // Two of these exceed the default -remoteWrite.maxBlockSize of 8 MB.
    let big = vec![b'x'; 5 * MB];
    let too_big = vec![b'x'; 9 * MB];
    let labels = |value: &'static str| [Label::new("a", value)];
    let samples = [Sample { value: 1.0, timestamp: 1 }; 3];
    let metadata = MetricMetadata { metric_family_name: "m".as_bytes().into(), ..MetricMetadata::default() };
    let big_labels = [Label { name: b"a".into(), value: (&big).into() }];
    let too_big_labels = [Label { name: b"a".into(), value: (&too_big).into() }];

    let small = labels("b");
    let ts = |labels, samples| TimeSeries { labels, samples };
    let metadatas = vec![metadata.clone(); 3];
    let tss = [ts(&big_labels[..], &samples[..]), ts(&big_labels[..], &samples[..])];
    assert_eq!(push_and_count(&tss, &metadatas), [vec![1, 1], vec![3, 3], vec![1, 2]]);
    // What can't be split is dropped, together with the metadata in the same block.
    let tss = [ts(&too_big_labels[..], &samples[..]), ts(&small[..], &samples[..])];
    assert_eq!(push_and_count(&tss, &[]), [vec![1], vec![3], vec![0]]);
    // This must finish for series without samples too.
    let nothing: [Vec<usize>; 3] = Default::default();
    assert_eq!(push_and_count(&[ts(&too_big_labels[..], &[])], &[]), nothing);
    assert_eq!(push_and_count(&[ts(&too_big_labels[..], &samples[..1])], &metadatas), nothing);

    let too_big_metadata = MetricMetadata { help: (&too_big).into(), ..metadata.clone() };
    assert_eq!(
        push_and_count(&[], &[metadata.clone(), too_big_metadata, metadata]),
        [vec![0, 0], vec![0, 0], vec![1, 1]]
    );
}

#[test]
fn pending_round_trip() {
    let mut p = Pending::default();
    let labels = [Label::new("__name__", "foo"), Label::new("a", "")];
    let samples = [Sample { value: 1.2345, timestamp: 10 }, Sample { value: -20.55, timestamp: 20 }];
    let ts = TimeSeries { labels: &labels, samples: &samples };
    p.add_series(&ts, Rounding { significant_figures: 0, round_digits: 1 });
    p.add_series(
        &TimeSeries { labels: &labels[..1], samples: &samples[..1] },
        Rounding { significant_figures: 2, round_digits: 100 },
    );
    let m = MetricMetadata {
        metric_type: MetricType::GAUGE,
        metric_family_name: b"foo".into(),
        help: b"some help".into(),
        unit: b"".into(),
        account_id: 1,
        project_id: 2,
    };
    p.add_metadata(&m);
    p.add_metadata(&MetricMetadata { unit: b"sec".into(), ..m.clone() });

    let mut blocks = Vec::new();
    assert!(p.push(
        &mut |block| {
            blocks.push(block.to_vec());
            true
        },
        true
    ));
    assert_eq!(blocks.len(), 1);
    let mut data = Vec::new();
    esm_encoding::encoding::decompress_zstd(&mut data, &blocks[0]).unwrap();
    let mut wr = esm_protocol::prompb::WriteRequest::default();
    wr.unmarshal_protobuf(&data).unwrap();
    let tss: Vec<_> = wr.timeseries().collect();
    assert_eq!(tss[0].labels, labels);
    assert_eq!(tss[0].samples.iter().map(|s| s.value).collect::<Vec<_>>(), [1.2, -20.6]);
    assert_eq!(tss[1].labels, &labels[..1]);
    assert_eq!(tss[1].samples, [Sample { value: 1.2, timestamp: 10 }]);
    assert_eq!(wr.metadata, [m.clone(), MetricMetadata { unit: b"sec".into(), ..m }]);
}
