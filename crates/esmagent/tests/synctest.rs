//! The `synctest` tests of Go. They replace the clock of the process, so they have their own binary.
mod persistentqueue {
    use std::time::Duration;

    use esm_fs::fs;
    use esm_runtime::clock::FakeClock;
    use esmagent::persistentqueue::Metainfo;
    use esmagent::persistentqueue::queue::Queue;

    #[test]
    fn flush_reader_metainfo_flushes_pending_writer_data() {
        let clock = FakeClock::install(946_684_800_000_000_000);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue-flush-reader-metainfo");
        let mut q = Queue::must_open(&path, "foobar", 0);

        let block = b"foobar";
        let mut data = (block.len() as u64).to_be_bytes().to_vec();
        data.extend_from_slice(block);
        // This flushes the data and metadata.
        q.write_block(&data).unwrap();
        // The second call updates the offset of the writer without flushing,
        // because the last flush was performed less than 1 second ago.
        q.write_block(&data).unwrap();
        assert_ne!(fs::must_file_size(q.writer_path()), q.writer_offset());
        clock.advance(Duration::from_secs(2));

        // This flushes the data and metadata.
        q.read_block(&mut Vec::new()).unwrap();

        assert_eq!(fs::must_file_size(q.writer_path()), q.writer_offset());
        let mi = Metainfo::read_from_file(&q.metainfo_path()).unwrap().unwrap();
        assert_eq!(mi.reader_offset, q.reader_offset());
        assert_eq!(mi.writer_offset, q.writer_offset());
        q.must_close();
    }
}

mod mdx {
    use std::time::Duration;

    use esm_protocol::prompb::{Label, TimeSeries};
    use esm_runtime::clock::FakeClock;
    use esmagent::mdx::Filter;

    /// Passes series with the given names and instances through the filter.
    fn push(filter: &Filter, series: &[(&str, &str)]) {
        let labelss: Vec<[Label<'_>; 3]> = series
            .iter()
            .map(|(name, instance)| {
                [Label::new("__name__", *name), Label::new("instance", *instance), Label::new("job", "test")]
            })
            .collect();
        let tss: Vec<_> = labelss.iter().map(|labels| TimeSeries { labels, samples: &[] }).collect();
        filter.filter(&tss);
    }

    /// Advances the time, and does the cleanup due every minute.
    fn sleep(clock: &FakeClock, filter: &Filter, minutes: usize) {
        for _ in 0..minutes {
            clock.advance(Duration::from_secs(60));
            filter.clean_stale();
        }
    }

    #[test]
    fn mdx_instance_cleanup() {
        let clock = FakeClock::install(946_684_800_000_000_000);
        let filter = Filter::new();
        push(
            &filter,
            &[
                ("vm_app_version", "victoria-metrics1:8428"),
                ("vm_up", "victoria-metrics1:8428"),
                ("go_gc_duration_seconds", "node-exporter1"),
                ("http_request_duration_seconds", "service1"),
                ("vm_app_version", "vmagent1:8429"),
                ("scrape_targets_up", "vmagent1:8429"),
            ],
        );
        sleep(&clock, &filter, 1);

        // the entries should not be cleaned.
        assert_eq!(filter.vm_instances_count(), 2);

        sleep(&clock, &filter, 58);
        // receive samples from victoria-metrics1:8428 after 59 minutes.
        // so the entry will be refreshed.
        push(&filter, &[("vm_up", "victoria-metrics1:8428")]);
        assert_eq!(filter.vm_instances_count(), 2);

        // entry for job:instance - test:vmagent1:8429 must be removed
        sleep(&clock, &filter, 4);
        assert_eq!(filter.vm_instances_count(), 1);

        // no samples in the last hour, so it should be removed from the mdx instance list.
        sleep(&clock, &filter, 120);
        assert_eq!(filter.vm_instances_count(), 0);
    }
}
