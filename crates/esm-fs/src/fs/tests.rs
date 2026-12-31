use super::*;

#[test]
fn is_temporary_file_name() {
    for (s, want) in [
        ("", false),
        (".", false),
        (".tmp", false),
        ("tmp.123", false),
        (".tmp.123.xx", false),
        (".tmp.1", true),
        ("asdf.dff.tmp.123", true),
        ("asdf.sdfds.tmp.dfd", false),
        ("dfd.sdfds.dfds.1232", false),
    ] {
        assert_eq!(super::is_temporary_file_name(s), want, "{s:?}");
    }
}

#[test]
fn writes_copies_and_removes() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    must_mkdir_fail_if_exist(&src);
    must_write_atomic(src.join("a"), b"one", false);
    must_write_atomic(src.join("a"), b"two", true);
    assert_eq!(std::fs::read(src.join("a")).unwrap(), b"two");
    assert_eq!(must_file_size(src.join("a")), 3);
    must_mkdir_if_not_exist(src.join("sub"));

    let (links, copy) = (tmp.path().join("links"), tmp.path().join("copy"));
    must_hard_link_files(&src, &links);
    must_copy_directory(&src, &copy);
    for dir in [&links, &copy] {
        let names: Vec<_> = must_read_dir(dir).iter().map(DirEntry::file_name).collect();
        assert_eq!(names, ["a"]);
    }

    let link = links.join("rel");
    symlink_relative(&src, &link).unwrap();
    assert_eq!(std::fs::read_link(&link).unwrap(), Path::new("../src"));

    must_remove_dir_contents(&links);
    assert!(is_path_exist(&links) && must_read_dir(&links).is_empty());
    assert!(is_path_exist(src.join("a")), "removing a symlink must keep its target");
    must_remove_path(&links);
    must_remove_dir(&src);
    assert!(!is_path_exist(&src));
    must_stop_dir_remover();
}

#[test]
fn locks_directories() {
    let tmp = tempfile::tempdir().unwrap();
    let lock = must_create_flock_file(tmp.path());
    assert!(File::open(tmp.path().join(FLOCK_FILENAME)).unwrap().try_lock().is_err());
    drop(lock);
    assert!(must_get_free_space(tmp.path()) <= must_get_total_space(tmp.path()));
}
