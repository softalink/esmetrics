//! Compares the reader with the one of Prometheus on a block written by the latter.
use std::path::{Path, PathBuf};

use super::*;

fn testdata() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/tsdb/block")
}

fn fnv64a(hash: u64, data: &[u8]) -> u64 {
    data.iter().fold(hash, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

fn summary(series: &Series<'_>) -> String {
    let labels: Vec<String> = series.labels.iter().map(|(n, v)| format!("{n}={v}")).collect();
    let (timestamps, values) = series.floats().unwrap();
    let hash = timestamps
        .iter()
        .zip(&values)
        .fold(0xcbf2_9ce4_8422_2325, |h, (t, v)| fnv64a(fnv64a(h, &t.to_be_bytes()), &v.to_bits().to_be_bytes()));
    format!("{} {} {hash:x}", labels.join(","), timestamps.len())
}

#[test]
fn selects_like_go() {
    let blocks = open_blocks(&testdata()).unwrap();
    let [block] = &blocks[..] else { panic!("got {} blocks", blocks.len()) };
    let expected = std::fs::read_to_string(testdata().join("expected.txt")).unwrap();
    let mut lines = expected.lines();
    let mut queries = 0;
    while let Some(line) = lines.next() {
        let fields: Vec<&str> = line.split('\t').collect();
        let ["query", min, max, name, re, count] = fields[..] else { panic!("{line}") };
        let matcher = RegexpMatcher::new(name, re).unwrap();
        let got = block.select(min.parse().unwrap(), max.parse().unwrap(), &matcher).unwrap();
        let got: Vec<String> = got.map(|s| summary(&s.unwrap())).collect();
        let want: Vec<&str> = lines.by_ref().take(count.parse().unwrap()).collect();
        assert_eq!(got, want, "{line}");
        queries += 1;
    }
    assert_eq!(queries, 23);
}

fn copy_block(to: &Path) -> PathBuf {
    let from = sub_dirs(&testdata()).unwrap().remove(0);
    let dir = to.join(from.file_name().unwrap());
    std::fs::create_dir_all(dir.join("chunks")).unwrap();
    for file in ["meta.json", "index", "tombstones", "chunks/000001"] {
        std::fs::copy(from.join(file), dir.join(file)).unwrap();
    }
    dir
}

/// Reads everything, so that all the decoders run.
fn read_all(dir: &Path) -> anyhow::Result<()> {
    let block = Block::open(dir, None)?;
    for series in block.select(i64::MIN, i64::MAX, &RegexpMatcher::new("job", "a|b")?)? {
        series?.floats()?;
    }
    Ok(())
}

#[test]
fn corrupted_files_are_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = copy_block(tmp.path());
    read_all(&dir).unwrap();
    for file in ["meta.json", "index", "tombstones", "chunks/000001"] {
        let path = dir.join(file);
        let data = std::fs::read(&path).unwrap();
        for i in 0..40 {
            let at = i * (data.len() - 1) / 39;
            // The size which was mapped must not change below, so there are new files.
            std::fs::remove_file(&path).unwrap();
            std::fs::write(&path, &data[..at]).unwrap();
            assert!(read_all(&dir).is_err(), "{file} truncated to {at}");
            std::fs::remove_file(&path).unwrap();
            let mut changed = data.clone();
            changed[at] ^= 0xff;
            std::fs::write(&path, &changed).unwrap();
            // Padding and unused parts have no checksums.
            let _ = read_all(&dir);
        }
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read_all(&dir).is_ok(), file == "tombstones", "{file} is missing");
        std::fs::write(&path, &data).unwrap();
    }
}

#[test]
fn corrupted_blocks_are_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = copy_block(tmp.path());
    std::fs::create_dir(tmp.path().join("wal")).unwrap();
    std::fs::create_dir(tmp.path().join("01JFJBS3YP1SHZ3PJQ6HK76EC3")).unwrap();
    assert_eq!(open_blocks(tmp.path()).unwrap().len(), 1);
    std::fs::write(dir.join("chunks/000001"), "short").unwrap();
    let err = format!("{:#}", open_blocks(tmp.path()).err().unwrap());
    let id = dir.file_name().unwrap().to_str().unwrap();
    assert_eq!(err, format!("corrupted block {id}: invalid segment header in segment 0: invalid size"));
    let err = format!("{:#}", open_blocks(&tmp.path().join("nosuch")).err().unwrap());
    assert!(err.starts_with("find blocks: open "), "{err}");
}

#[test]
fn invalid_regexps_are_errors() {
    for re in ["a)|(b", "(", "["] {
        assert!(RegexpMatcher::new("a", re).is_err(), "{re}");
    }
}
