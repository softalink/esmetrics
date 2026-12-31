use std::collections::HashMap;

use md5::Digest;

use super::*;

#[test]
fn fs_list_parts_with_trailing_slash_in_dir() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("testfile"), "x").unwrap();

    // trailing slash must not cause list_parts to panic
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10823
    let fs = Fs::new(&format!("{}/", dir.path().display()), 0).unwrap();
    let parts = fs.list_parts().unwrap();
    assert_eq!(parts.len(), 1);
}

#[test]
fn fs_list_parts_md5() {
    let dir = tempfile::tempdir().unwrap();
    let partition_dir = dir.path().join("data/small/2026_01");
    fs::create_dir_all(&partition_dir).unwrap();
    let parts_json = br#"["a","b"]"#;
    fs::write(partition_dir.join("parts.json"), parts_json).unwrap();
    fs::write(partition_dir.join("values.bin"), "xyz").unwrap();

    let fs = Fs::new(dir.path().to_str().unwrap(), 0).unwrap();
    let parts = fs.list_parts().unwrap();
    let md5s: HashMap<_, _> = parts.into_iter().map(|p| (p.path, p.md5)).collect();
    assert_eq!(md5s["data/small/2026_01/parts.json"], md5::Md5::digest(parts_json).to_vec());
    assert!(md5s["data/small/2026_01/values.bin"].is_empty());
}

#[test]
fn writes_part_through_tmp_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut fs = Fs::new(dir.path().to_str().unwrap(), 0).unwrap();
    fs.use_tmp_files = true;
    let part = |offset, size| Part { path: "a/b".into(), file_size: 5, offset, size, ..Part::default() };
    fs.preallocate_file(&part(0, 3)).unwrap();
    let write = |p: &Part, data: &[u8]| -> Result<()> {
        let mut w = fs.new_direct_writer(p)?;
        w.write_all(data)?;
        w.close()
    };
    write(&part(0, 3), b"abc").unwrap();
    write(&part(3, 2), b"de").unwrap();
    assert_eq!(write(&part(3, 2), b"d").unwrap_err().to_string(), "missing data writes for 1 bytes");
    assert!(write(&part(3, 2), b"def").unwrap_err().to_string().contains("too much data written"));
    // The temporary files are only for preallocation.
    assert_eq!(fs.list_parts().unwrap().is_empty(), CAN_PREALLOCATE);
    fs.finalize_file(&part(0, 3)).unwrap();
    assert_eq!(std::fs::read(dir.path().join("a/b")).unwrap(), b"abcde");

    let mut data = String::new();
    fs.new_reader(&part(1, 3)).unwrap().read_to_string(&mut data).unwrap();
    assert_eq!(data, "bcd");
    assert!(fs.new_reader(&Part { path: "missing".into(), ..Part::default() }).is_err());

    std::fs::write(dir.path().join("a/left.tmp"), "x").unwrap();
    fs.cleanup_tmp_files().unwrap();
    assert_eq!(std::fs::exists(dir.path().join("a/left.tmp")).unwrap(), !CAN_PREALLOCATE);
    assert_eq!(fs.delete_path("a/b").unwrap(), 5);
    assert_eq!(fs.delete_path("a/b").unwrap(), 0);
}
