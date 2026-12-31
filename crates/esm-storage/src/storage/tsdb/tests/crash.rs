//! The state left on disk by a crash.
use super::*;

/// Copies the files as they are, like a crash leaves them.
fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let dst = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &dst);
        } else {
            std::fs::copy(entry.path(), dst).unwrap();
        }
    }
}

/// Samples without their index entries are invisible or, worse, hide other samples of the series.
/// Go flushes the index and the data on independent schedules, so there it may happen.
#[test]
fn index_entries_reach_disk_before_their_samples() {
    let dir = tempfile::tempdir().unwrap();
    let (path, crashed) = (dir.path().join("storage"), dir.path().join("crashed"));
    let s = open(&path);
    // Every day needs its own index entries for the same series.
    let mut want = Vec::new();
    for day in 1..=5 {
        let timestamp = date(2024, 1, day);
        let mrs: Vec<_> =
            (0..100).map(|i| metric_row(&format!("metric_{i}"), &[("job", "a")], timestamp + i, i as f64)).collect();
        s.add_rows(&mrs, 64);
        for ptw in s.table().get_all_partitions() {
            ptw.pt().flush_inmemory_rows_to_files();
        }
        want.extend(mrs);
    }
    copy_dir(&path, &crashed);
    s.must_close();

    let s = open(&crashed);
    for day in 1..=5 {
        let mrs = &want[(day - 1) * 100..day * 100];
        let day = day as i64;
        check_search_result(&s, days((2024, 1, day), (2024, 1, day)), &name_filter(".*"), mrs)
            .unwrap_or_else(|e| panic!("day {day}: {e:#}"));
    }
    check_search_result(&s, days((2024, 1, 1), (2024, 1, 5)), &name_filter(".*"), &want).unwrap();
    s.must_close();
}
