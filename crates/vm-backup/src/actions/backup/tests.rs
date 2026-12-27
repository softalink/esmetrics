use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

use super::super::{RemoteBackupCopy, Restore, new_remote_fs};
use super::*;
use crate::Context;

const SNAPSHOT: &str = "20260628121314-16EB56ADB4110CF2";

fn write(dir: &str, files: &[(&str, &[u8])]) {
    for (name, data) in files {
        let path = Path::new(dir).join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
}

/// The files in `dir` with their contents.
fn tree(dir: &str) -> BTreeMap<String, Vec<u8>> {
    let files = crate::fscommon::list_files(dir).unwrap();
    files.into_iter().map(|f| (f[dir.len() + 1..].to_owned(), fs::read(&f).unwrap())).collect()
}

fn restore(src: &dyn RemoteFs, dir: &str) -> Result<()> {
    let mut dst = fslocal::Fs::new(dir, 0).unwrap();
    Restore {
        concurrency: 3,
        src,
        dst: &mut dst,
        skip_backup_complete_check: false,
        skip_preallocation: false,
        restore_since: Duration::ZERO,
        restore_partitions: None,
        allow_partial_restore_without_legacy_index: false,
    }
    .run(&Context::default())
}

#[test]
fn backup_copy_and_restore() {
    let tmp = tempfile::tempdir().unwrap();
    let path = |name: &str| format!("{}/{name}", tmp.path().display());
    let ctx = Context::default();
    let remote = |name: &str| new_remote_fs(&ctx, &format!("fs://{}", path(name))).unwrap();
    let snapshot = path(SNAPSHOT);
    let big: Vec<u8> = (0..5_000_000u32).map(|i| (i % 253) as u8).collect();
    write(&snapshot, &[("data/small/2026_06/parts.json", b"[1]"), ("data/small/2026_06/A/v.bin", &big), ("e", b"")]);

    let (first, second, copy) = (remote("first"), remote("second"), remote("copy"));
    let src = fslocal::Fs::new(&snapshot, 0).unwrap();
    let run = |dst: &dyn RemoteFs, origin: Option<&dyn OriginFs>| {
        Backup { concurrency: 3, src: &src, dst, origin }.run().unwrap();
    };
    run(&*first, None);
    let metadata = String::from_utf8(first.read_file(BACKUP_METADATA_FILENAME).unwrap()).unwrap();
    assert!(metadata.starts_with(r#"{"created_at":"2026-06-28T12:13:14Z","completed_at":"2"#), "{metadata}");
    restore(&*first, &path("restored")).unwrap();
    assert_eq!(tree(&path("restored")), tree(&snapshot));

    // A changed mutable file of the same size and a removed file.
    write(&snapshot, &[("data/small/2026_06/parts.json", b"[2]")]);
    fs::remove_file(format!("{snapshot}/e")).unwrap();
    run(&*second, Some(&*first));
    run(&*first, None);
    RemoteBackupCopy { concurrency: 3, src: &*second, dst: &*copy }.run().unwrap();
    for src in [&first, &second, &copy] {
        restore(&**src, &path("restored")).unwrap();
        assert_eq!(tree(&path("restored")), tree(&snapshot), "{src}");
        assert!(!fs::exists(path("restored/restore-in-progress")).unwrap());
    }

    first.delete_file(BACKUP_COMPLETE_FILENAME).unwrap();
    let err = restore(&*first, &path("restored")).unwrap_err().to_string();
    assert!(err.starts_with("cannot find backup_complete.ignore file in fsremote"), "{err}");
}

#[test]
fn rfc3339_with_offsets() {
    assert_eq!(format_rfc3339(1_651_580_198, 0), "2022-05-03T12:16:38Z");
    assert_eq!(format_rfc3339(1_651_580_198, 5 * 3600 + 1800), "2022-05-03T17:46:38+05:30");
    assert_eq!(format_rfc3339(1_651_580_198, -13 * 3600), "2022-05-02T23:16:38-13:00");
}
