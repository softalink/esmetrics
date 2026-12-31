//! A storage without free disk space. The limit is process-wide, so this is the only test of the
//! binary.
use std::sync::Arc;

use esm_app_storage::{ReadOnlyError, VMStorage};
use esm_storage::storage::{MetricRow, OpenOptions, Storage, tsdb};

#[test]
fn read_only() {
    let dir = tempfile::tempdir().unwrap();
    tsdb::set_free_disk_space_limit(u64::MAX);
    let s = Storage::must_open(dir.path(), OpenOptions::default());
    let vms = VMStorage::new(s, 1, Arc::new(|_, _| panic!("nothing is added")));
    assert!(vms.is_read_only());
    assert_eq!(vms.rows_inserter().err(), Some(ReadOnlyError));
    assert_eq!(vms.write_rows(&[MetricRow::default()]), Err(ReadOnlyError));
    assert_eq!(vms.write_metadata(&[]), Err(ReadOnlyError));
    assert_eq!(
        ReadOnlyError.to_string(),
        "the storage is in read-only mode; check -storage.minFreeDiskSpaceBytes command-line flag value"
    );
    vms.stop();
}
