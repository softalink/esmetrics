//! Port of `lib/storage/metricsmetadata/storage_syntest_test.go`.
//!
//! Go's `time.Sleep` + `synctest.Wait` are `FakeClock::advance` + `Storage::clean_by_timeout`.

mod metricsmetadata {
    use std::time::Duration;

    use esm_runtime::clock::FakeClock;
    use esm_storage::storage::metricsmetadata::{
        BUCKETS_COUNT, METADATA_EXPIRE_DURATION, MetadataStorageMetrics, Row, Storage,
    };

    fn rows(ids: &[u32]) -> Vec<Row> {
        ids.iter()
            .map(|id| Row {
                metric_family_name: format!("metric_name_{id}").into(),
                help: "some useless help message".into(),
                unit: "seconds".into(),
                ..Row::default()
            })
            .collect()
    }

    #[test]
    fn write_eviction() {
        // 2000-01-01, as in synctest.
        let clock = FakeClock::install(946_684_800 * 1_000_000_000);
        let s = Storage::new(256 * BUCKETS_COUNT);
        let check = |ids: &[u32]| {
            let mut expected = rows(ids);
            expected.sort_by(|a, b| a.metric_family_name.cmp(&b.metric_family_name));
            let got: Vec<_> = s.get(0, b"").iter().map(|row| (**row).clone()).collect();
            assert_eq!(got, expected);
        };

        s.add(&rows(&[1, 2, 3, 4]));
        check(&[2, 1, 4]);

        // evict all previous records by max storage size
        s.add(&rows(&[6, 7, 9, 10, 11]));
        check(&[6, 7, 9, 10, 11]);

        // evict all records based on expire duration
        clock.advance(METADATA_EXPIRE_DURATION + Duration::from_secs(3600));
        s.clean_by_timeout();
        check(&[]);
        let mut m = MetadataStorageMetrics::default();
        s.update_metrics(&mut m);
        assert_eq!((m.current_size_bytes, m.items_current), (0, 0));
        s.must_close();
    }
}
