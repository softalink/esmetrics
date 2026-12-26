use super::*;
use crate::fs::{must_remove_path, must_write_sync};

#[test]
fn reader_at() {
    const FILE_SIZE: usize = 8 * 1024 * 1024;
    for buf_size in [1, 10, 100, 1000, 10_000, 100_000] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("TestReaderAt");
        must_write_sync(&path, &vec![0; FILE_SIZE]);
        let r = ReaderAt::open(&path);
        let mut buf = vec![1; buf_size];
        for offset in (0..FILE_SIZE - buf_size).step_by(buf_size) {
            r.must_read_at(&mut buf[..0], offset as u64);
            r.must_read_at(&mut buf, offset as u64);
        }
        assert!(buf.iter().all(|&b| b == 0));
        drop(r);
        must_remove_path(&path);
    }
}

#[test]
fn reads_the_same_via_mmap_and_pread() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data");
    let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    must_write_sync(&path, &data);
    for use_mmap in [true, false] {
        let r = MmapReader::new(&path, File::open(&path).unwrap(), use_mmap);
        assert_eq!(r.data.is_some(), use_mmap);
        // The first read may use pread, the second one mmap.
        for _ in 0..2 {
            let mut buf = vec![0; 20_000];
            r.must_read_at(&path, &mut buf, 80_000);
            assert_eq!(buf, data[80_000..]);
        }
    }
    let r = ReaderAt::from_file(&path, File::open(&path).unwrap()).with_advise_random_read(true);
    r.must_fadvise_sequential_read(true);
    let mut buf = [0; 3];
    r.must_read_at(&mut buf, 4095);
    assert_eq!(buf, data[4095..4098]);
}

#[test]
#[should_panic(expected = "out of allowed range")]
fn panics_past_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data");
    must_write_sync(&path, b"abc");
    ReaderAt::open(&path).must_read_at(&mut [0; 2], 2);
}
