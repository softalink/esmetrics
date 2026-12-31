use std::io::Write;
use std::path::Path;

use flate2::Compression;
use flate2::write::GzEncoder;

use super::*;

/// The id of the block in `testdata`.
const ID: &str = "01MAWJFYP4W1WEYEN55EVBERRN";

fn write_index(dir: &Path, json: &str) {
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(json.as_bytes()).unwrap();
    std::fs::write(dir.join(BUCKET_INDEX), gz.finish().unwrap()).unwrap();
}

fn client(dir: &Path) -> Client {
    let cfg = Config {
        path: format!("fs://{}", dir.parent().unwrap().display()),
        tenant_id: dir.file_name().unwrap().to_str().unwrap().to_owned(),
        time_min: "2023-11-01".to_owned(),
        time_max: "2023-12-01".to_owned(),
        label_value: ".*".to_owned(),
        ..Config::default()
    };
    Client::new(&Context::default(), cfg).unwrap()
}

#[test]
fn reads_blocks_of_a_tenant() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("tenant");
    std::fs::create_dir(&dir).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/tsdb/block").join(ID);
    esm_testutil::symlink(source, dir.join(ID)).unwrap();

    let err = |c: &Client| format!("{:#}", c.explore().err().unwrap());
    assert_eq!(err(&client(&dir)), "failed to fetch index file: bucket-index.json.gz not found");
    std::fs::write(dir.join(BUCKET_INDEX), "{}").unwrap();
    assert!(err(&client(&dir)).ends_with("failed to create gzip reader: gzip: invalid header"));

    let block = |id: &str, min: i64, max: i64, format: &str, segments: i64| {
        format!(
            r#"{{"block_id":"{id}","min_time":{min},"max_time":{max},"segments_format":"{format}","segments_num":{segments},"uploaded_at":1}}"#
        )
    };
    let (min, max) = (1_699_999_200_018, 1_700_001_990_981);
    let other = "01JFJBS3YP1SHZ3PJQ6HK76EC3";
    let blocks = [
        block(other, 1, 2, "1b6d", 1),
        block(ID, min, max, "1b6d", 1),
        block(other, min, max, "1b6d", 1),
        block(ID, min, max, "1b6d", 2),
    ];
    write_index(&dir, &format!(r#"{{"version":1,"blocks":[{}],"block_deletion_marks":null}}"#, blocks.join(",")));
    let client = client(&dir);
    let readers = client.explore().unwrap();
    assert_eq!(readers.len(), 3);

    assert_eq!(readers[0].shown_id(), Ulid::default());
    let opened = readers[0].open().unwrap();
    // As in Go, the tombstones aren't fetched. They would delete two of the series.
    assert_eq!(client.filter().select(&opened.block).unwrap().count(), 70);
    assert_eq!(readers[0].shown_id().to_string(), ID);
    drop(opened);

    let err = |r: &LazyBlockReader| format!("{:#}", r.open().err().unwrap());
    assert_eq!(err(&readers[1]), format!("block meta {other} not found"));
    assert_eq!(err(&readers[2]), format!("failed to fetch chunk file: \"000002\": block meta {ID} not found"));

    write_index(&dir, &format!(r#"{{"blocks":[{}]}}"#, block(ID, min, max, "2", 1)));
    let err = format!("{:#}", client.explore().err().unwrap());
    assert_eq!(err, "failed to create lazy block reader: unsupported segments format: 2");
}

#[test]
fn rejects_invalid_configs() {
    let err = |path: &str| {
        let cfg = Config { path: path.to_owned(), ..Config::default() };
        format!("{:#}", Client::new(&Context::default(), cfg).err().unwrap())
    };
    assert_eq!(err(""), "path cannot be empty");
    let schemes = "Supported schemes: `gs://`, `s3://`, `azblob://`, `fs://`";
    assert_eq!(err("a"), format!("cannot parse `-src`=\"a\": missing scheme in path \"a\". {schemes}"));
    assert_eq!(err("fs://a"), "cannot parse `-src`=\"fs://a\": dir must be absolute; got \"a\"");
    assert_eq!(err("gs://a"), "cannot parse `-src`=\"gs://a\": missing directory on the gcs bucket \"a\"");
    assert_eq!(err("ftp://a/b"), "cannot parse `-src`=\"ftp://a/b\": unsupported scheme \"ftp\"");
    let dir = if cfg!(windows) { "fs://C:/a" } else { "fs:///a" };
    assert!(err(dir).starts_with("failed to parse min time in filter: cannot parse"), "{}", err(dir));
}
