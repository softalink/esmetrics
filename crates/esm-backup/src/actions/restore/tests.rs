use super::*;
use esm_util::regexutil::compile;

const DAY: i64 = 24 * 3600 * 1_000_000_000;

/// Nanoseconds since the Unix epoch.
fn date(y: i64, m: i64, d: i64, hour: i64) -> i64 {
    days_from_civil(y, m, d) * DAY + hour * DAY / 24
}

fn make_part(path: &str) -> Part {
    Part { path: path.to_owned(), file_size: 100, size: 100, actual_size: 100, ..Part::default() }
}

#[test]
fn extract_partition_name() {
    let f = |part_path: &str, expected: &str| {
        assert_eq!(super::extract_partition_name(part_path), expected, "{part_path:?}");
    };

    // Small partition files.
    f("data/small/2024_01/parts.json", "2024_01");
    f("data/small/2024_01/some/nested/file.bin", "2024_01");

    // Big partition files.
    f("data/big/2026_06/parts.json", "2026_06");

    // IndexDB partition files.
    f("data/indexdb/2023_12/index.dat", "2023_12");

    // Non-partition paths — expect empty string.
    f("data/small/file.bin", "");
    f("data/small/snapshots/file.bin", "");
    f("indexdb/1838A2E6BE5C4E9F/parts.json", "");
    f("metadata/tenantsMetadata.json", "");
    f("parts.json", "");
    f("backup_complete", "");
    f("", "");
}

#[test]
fn filter_partitions() {
    // Fixed reference time: 2026-06-28 00:00:00 UTC
    let now = date(2026, 6, 28, 0);
    let all_paths = [
        "data/small/2024_01/parts.json",
        "data/small/2024_01/file.bin",
        "data/big/2024_01/big.bin",
        "data/indexdb/2024_01/index.dat",
        "data/small/2024_06/parts.json",
        "data/small/2024_06/file.bin",
        "data/big/2024_06/big.bin",
        "data/indexdb/2024_06/index.dat",
        "data/small/2025_12/file.bin",
        "data/small/2026_06/parts.json",
        "data/small/2026_06/file.bin",
        "data/big/2026_06/big.bin",
        "data/indexdb/2026_06/index.dat",
        "data/big/snapshots/data.bin",
        "indexdb/1838A2E6BE5C4E9F/parts.json",
        "metadata/tenantsMetadata.json",
    ];
    let f = |restore_since: i64, restore_partitions: &str, want_paths: &[&str]| {
        let re = (!restore_partitions.is_empty()).then(|| compile(restore_partitions).unwrap());
        let parts = all_paths.map(make_part).to_vec();
        let since = Duration::from_nanos(restore_since as u64);
        let got = super::filter_partitions(parts, since, re.as_ref(), now).unwrap();
        let got: Vec<&str> = got.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(got, want_paths, "{restore_since} {restore_partitions:?}");
    };

    // No filters — all parts pass through except the legacy indexdb.
    f(
        0,
        "",
        &[
            "data/small/2024_01/parts.json",
            "data/small/2024_01/file.bin",
            "data/big/2024_01/big.bin",
            "data/indexdb/2024_01/index.dat",
            "data/small/2024_06/parts.json",
            "data/small/2024_06/file.bin",
            "data/big/2024_06/big.bin",
            "data/indexdb/2024_06/index.dat",
            "data/small/2025_12/file.bin",
            "data/small/2026_06/parts.json",
            "data/small/2026_06/file.bin",
            "data/big/2026_06/big.bin",
            "data/indexdb/2026_06/index.dat",
            "data/big/snapshots/data.bin",
            "metadata/tenantsMetadata.json",
        ],
    );

    // restorePartitions=2024_01 — only Jan 2024 plus non-partition files.
    f(
        0,
        "2024_01",
        &[
            "data/small/2024_01/parts.json",
            "data/small/2024_01/file.bin",
            "data/big/2024_01/big.bin",
            "data/indexdb/2024_01/index.dat",
            "data/big/snapshots/data.bin",
            "metadata/tenantsMetadata.json",
        ],
    );

    // restorePartitions=2024_01|2026_06 — two explicit partitions plus non-partition files.
    f(
        0,
        "2024_01|2026_06",
        &[
            "data/small/2024_01/parts.json",
            "data/small/2024_01/file.bin",
            "data/big/2024_01/big.bin",
            "data/indexdb/2024_01/index.dat",
            "data/small/2026_06/parts.json",
            "data/small/2026_06/file.bin",
            "data/big/2026_06/big.bin",
            "data/indexdb/2026_06/index.dat",
            "data/big/snapshots/data.bin",
            "metadata/tenantsMetadata.json",
        ],
    );

    // restorePartitions=2024_.* — every 2024 partition (regexp, not a literal list) plus non-partition files.
    f(
        0,
        "2024_.*",
        &[
            "data/small/2024_01/parts.json",
            "data/small/2024_01/file.bin",
            "data/big/2024_01/big.bin",
            "data/indexdb/2024_01/index.dat",
            "data/small/2024_06/parts.json",
            "data/small/2024_06/file.bin",
            "data/big/2024_06/big.bin",
            "data/indexdb/2024_06/index.dat",
            "data/big/snapshots/data.bin",
            "metadata/tenantsMetadata.json",
        ],
    );

    // restoreSince=2y from 2026-06-28: cutoff is 2024-06-28.
    // 2024_01 ends 2024-02-01 — before cutoff, excluded.
    // 2024_06 ends 2024-07-01 — after cutoff (Jul 1 > Jun 28), included.
    // 2025_12 ends 2026-01-01 — after cutoff, included.
    // 2026_06 ends 2026-07-01 — after cutoff, included.
    let two_years = 2 * 365 * DAY;
    f(
        two_years,
        "",
        &[
            "data/small/2024_06/parts.json",
            "data/small/2024_06/file.bin",
            "data/big/2024_06/big.bin",
            "data/indexdb/2024_06/index.dat",
            "data/small/2025_12/file.bin",
            "data/small/2026_06/parts.json",
            "data/small/2026_06/file.bin",
            "data/big/2026_06/big.bin",
            "data/indexdb/2026_06/index.dat",
            "data/big/snapshots/data.bin",
            "metadata/tenantsMetadata.json",
        ],
    );

    // December rollover: 2025_12 ends 2026-01-01 (time.Date normalizes month 13)
    // Cutoff 2025-12-31 23:00 — 2025_12 included.
    f(
        now - date(2025, 12, 31, 23),
        "",
        &[
            "data/small/2025_12/file.bin",
            "data/small/2026_06/parts.json",
            "data/small/2026_06/file.bin",
            "data/big/2026_06/big.bin",
            "data/indexdb/2026_06/index.dat",
            "data/big/snapshots/data.bin",
            "metadata/tenantsMetadata.json",
        ],
    );
    // Cutoff exactly 2026-01-01 — 2025_12 excluded, since the partition end is exclusive.
    f(
        now - date(2026, 1, 1, 0),
        "",
        &[
            "data/small/2026_06/parts.json",
            "data/small/2026_06/file.bin",
            "data/big/2026_06/big.bin",
            "data/indexdb/2026_06/index.dat",
            "data/big/snapshots/data.bin",
            "metadata/tenantsMetadata.json",
        ],
    );

    // Both filters: restoreSince=2y AND restorePartitions=2026_06 — only 2026_06 plus non-partition files.
    f(
        two_years,
        "2026_06",
        &[
            "data/small/2026_06/parts.json",
            "data/small/2026_06/file.bin",
            "data/big/2026_06/big.bin",
            "data/indexdb/2026_06/index.dat",
            "data/big/snapshots/data.bin",
            "metadata/tenantsMetadata.json",
        ],
    );
}

#[test]
fn filter_partitions_nothing_selected() {
    let now = date(2026, 6, 28, 0);
    let parts = ["data/small/2024_01/file.bin", "data/small/2024_02/file.bin", "metadata/tenantsMetadata.json"];
    let re = compile("9999_01").unwrap();
    let err = super::filter_partitions(parts.map(make_part).to_vec(), Duration::ZERO, Some(&re), now).unwrap_err();
    assert_eq!(
        err.to_string(),
        "-restoreSince and -restorePartitions don't select any of 2 partitions in the backup; check the flag values"
    );
}

#[test]
fn rejects_incomplete_files() {
    let part = |path: &str, offset, size| Part {
        path: path.to_owned(),
        file_size: 10,
        offset,
        size,
        actual_size: size,
        ..Part::default()
    };
    let f = |parts: &[Part], want: &str| {
        let got = check_parts_cover_files(parts).map_or_else(|e| e.to_string(), |()| String::new());
        assert!(got.contains(want) && got.is_empty() == want.is_empty(), "got {got:?}; want {want:?}");
    };
    f(&[], "");
    f(&[part("a", 0, 10), part("b", 0, 4), part("b", 4, 6)], "");
    f(&[part("a", 0, 9), part("b", 0, 10)], "invalid size for \"a\"; got 9; want 10");
    f(&[part("a", 0, 9)], "invalid size for \"a\"; got 9; want 10");
    f(&[part("a", 0, 5), part("a", 4, 6)], "there is an overlap in 1 bytes");
    f(&[part("a", 1, 9)], "there is a gap in 1 bytes from file start");
    f(&[part("a", 0, 4), part("a", 5, 5)], "there is a gap in 1 bytes between");
    f(&[Part { actual_size: 9, ..part("a", 0, 10) }], "invalid size for part{path: \"a\"");
    f(&[part("a", 0, 10), part("a", 10, u64::MAX)], "invalid size");
}
