//! The `synctest` tests of Go. They replace the clock of the process, so they have their own binary.
mod persistentqueue {
    use std::time::Duration;

    use vm_fs::fs;
    use vm_runtime::clock::FakeClock;
    use vmagent::persistentqueue::Metainfo;
    use vmagent::persistentqueue::queue::Queue;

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
