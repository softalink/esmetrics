use std::collections::HashMap;
use std::time::Instant;

use md5::Digest;
use parking_lot::Mutex;

use super::*;
use crate::testutil::{Answer, Received, Server};

/// The data of an object and its ETag.
type Store = Mutex<BTreeMap<String, (Vec<u8>, String)>>;

fn error(status: u16, code: &str) -> Answer {
    let body = format!(r#"<?xml version="1.0"?><Error><Code>{code}</Code><Message>msg</Message></Error>"#);
    Answer::new(status, body).with_header("X-Amz-Request-Id", "RID").with_header("X-Amz-Id-2", "HID")
}

fn hex_md5(data: &[u8]) -> String {
    md5::Md5::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// Answers a request for the bucket `b` with path-style URLs. The listings have two objects per page.
fn answer(store: &Store, uploads: &Mutex<BTreeMap<u32, Vec<u8>>>, r: &Received) -> Answer {
    let key = r.path.strip_prefix("/b").unwrap().trim_start_matches('/').to_owned();
    let mut store = store.lock();
    match r.method.as_str() {
        "GET" if key.is_empty() && r.query.has("versions") => {
            let version =
                |v: &str| format!("<Version><Key>{}</Key><VersionId>{v}</VersionId></Version>", r.query.get("prefix"));
            Answer::new(200, format!("<ListVersionsResult>{}{}</ListVersionsResult>", version("v 1"), version("v2")))
        }
        "GET" if key.is_empty() => {
            let start = r.query.get("continuation-token").trim_end_matches(" +").parse().unwrap_or(0);
            let keys: Vec<_> = store.iter().filter(|(k, _)| k.starts_with(r.query.get("prefix"))).collect();
            let mut page = String::new();
            for (k, (data, etag)) in keys.iter().skip(start).take(2) {
                let (k, size) = (k.replace('&', "&amp;"), data.len());
                page +=
                    &format!("<Contents><Key>{k}</Key><ETag>&quot;{etag}&quot;</ETag><Size>{size}</Size></Contents>");
            }
            let more = start + 2 < keys.len();
            let next = if more {
                format!("<NextContinuationToken>{} +</NextContinuationToken>", start + 2)
            } else {
                String::new()
            };
            Answer::new(
                200,
                format!("<ListBucketResult><IsTruncated>{more}</IsTruncated>{next}{page}</ListBucketResult>"),
            )
        }
        "GET" => match store.get(&key) {
            Some((data, _)) => Answer::new(200, data.clone()),
            None => error(404, "NoSuchKey"),
        },
        "POST" if r.query.has("uploads") => {
            Answer::new(200, "<InitiateMultipartUploadResult><UploadId>u+1</UploadId></InitiateMultipartUploadResult>")
        }
        "PUT" if r.query.has("partNumber") => {
            assert_eq!(r.query.get("uploadId"), "u+1");
            uploads.lock().insert(r.query.get("partNumber").parse().unwrap(), r.body.clone());
            Answer::new(200, "").with_header("ETag", format!("\"{}\"", hex_md5(&r.body)))
        }
        "POST" => {
            let parts = std::mem::take(&mut *uploads.lock());
            assert_eq!(r.body_str().matches("<Part>").count(), parts.len());
            let etag = format!("etag-{}", parts.len());
            store.insert(key, (parts.into_values().flatten().collect(), etag));
            Answer::new(200, "<CompleteMultipartUploadResult/>")
        }
        "PUT" if r.headers.contains("X-Amz-Copy-Source") => {
            let src = esm_http::url::path_unescape(r.headers.value("X-Amz-Copy-Source")).unwrap();
            let object = store[src.strip_prefix("/b/").unwrap()].clone();
            store.insert(key, object);
            Answer::new(200, "<CopyObjectResult/>")
        }
        "PUT" => {
            store.insert(key, (r.body.clone(), hex_md5(&r.body)));
            Answer::new(200, "")
        }
        "DELETE" => {
            store.remove(&key);
            Answer::new(204, "")
        }
        m => panic!("unexpected method {m}"),
    }
}

/// `faults` maps the numbers of requests, starting from one, to their answers.
fn serve(faults: Vec<(usize, fn() -> Answer)>) -> Server {
    let (store, uploads) = (Store::default(), Mutex::default());
    let count = Mutex::new(0);
    Server::start(move |r| {
        let n = {
            let mut count = count.lock();
            *count += 1;
            *count
        };
        match faults.iter().find(|(i, _)| *i == n) {
            Some((_, fault)) => fault(),
            None => answer(&store, &uploads, r),
        }
    })
}

fn test_env(name: &str) -> Option<String> {
    match name {
        "AWS_ACCESS_KEY_ID" => Some("AKID".to_owned()),
        "AWS_SECRET_ACCESS_KEY" => Some("TOPSECRET".to_owned()),
        _ => None,
    }
}

fn new_fs(server: &Server, options: Options) -> Fs {
    let options =
        Options { bucket: "b".into(), custom_endpoint: server.url.clone(), force_path_style: true, ..options };
    let dir = if options.dir.is_empty() { "d".into() } else { options.dir.clone() };
    let options = Options { dir, ..options };
    let mut fs = Fs::with_env(&Context::default(), options, &test_env).unwrap();
    fs.api.backoff_unit = Duration::from_micros(10);
    fs
}

fn part(path: &str, size: usize) -> Part {
    Part { path: path.into(), file_size: size as u64, size: size as u64, ..Part::default() }
}

#[test]
fn stores_parts_and_files() {
    let server = serve(Vec::new());
    let fs = new_fs(&server, Options { dir: "//dir/a".into(), ..Options::default() });
    assert_eq!(fs.to_string(), r#"S3{bucket: "b", dir: "dir/a/"}"#);
    let big: Vec<u8> = (0..2 * UPLOAD_PART_SIZE + 7).map(|i| (i % 249) as u8).collect();
    let objects: [(&str, &[u8]); 5] = [
        ("x/parts.json", b"[1]"),
        ("x/empty", b""),
        ("x/we ird+&%2F", b"w"),
        ("x/exact", &big[..UPLOAD_PART_SIZE]),
        ("x/big", &big),
    ];
    for (path, data) in objects {
        fs.upload_part(&part(path, data.len()), &mut &*data).unwrap();
    }
    assert!(fs.upload_part(&part("x/y", 3), &mut &b"ab"[..]).is_err());
    fs.create_file("backup_complete.ignore", b"abc").unwrap();
    fs.create_file("unknown", b"").unwrap();
    assert!(fs.has_file("unknown").unwrap() && !fs.has_file("missing").unwrap());
    assert_eq!(fs.read_file("backup_complete.ignore").unwrap(), b"abc");
    assert!(fs.read_file("missing").is_err());

    let parts: HashMap<_, _> = fs.list_parts().unwrap().into_iter().map(|p| (p.path.clone(), p)).collect();
    assert_eq!(parts.len(), 6);
    for (path, data) in objects {
        assert_eq!(parts[path].actual_size, data.len() as u64);
    }
    assert_eq!(parts["x/parts.json"].md5, md5::Md5::digest(b"[1]").to_vec());
    assert!(parts["x/big"].md5.is_empty() && parts["x/exact"].md5.is_empty());

    let copy = new_fs(&server, Options { dir: "copy".into(), ..Options::default() });
    for (path, data) in objects {
        let p = part(path, data.len());
        copy.copy_part(&fs, &p).unwrap();
        let mut out = Vec::new();
        copy.download_part(&p, &mut out).unwrap();
        assert!(out == data, "{path}");
        copy.delete_part(&p).unwrap();
        assert!(copy.download_part(&p, &mut out).is_err());
    }
    copy.delete_file("missing").unwrap();
    assert!(copy.list_parts().unwrap().is_empty());
    let other = crate::fsremote::Fs { dir: "/x".into() };
    assert!(copy.copy_part(&other, &part("x", 1)).unwrap_err().to_string().ends_with("both of them must be S3"));
}

#[test]
fn sends_the_settings_of_objects() {
    let server = serve(Vec::new());
    let map = |k: &str, v: &str| BTreeMap::from([(k.to_owned(), v.to_owned())]);
    let options = Options {
        storage_class: "GLACIER".into(),
        checksum_algorithm: "CRC32C".into(),
        sse_kms_key_id: "key".into(),
        sse_algorithm: "aws:kms".into(),
        acl: "private".into(),
        metadata: map("m", "v 1"),
        tags: BTreeMap::from([("t".to_owned(), "1".to_owned()), ("a".to_owned(), "2".to_owned())]),
        ..Options::default()
    };
    let fs = new_fs(&server, options.clone());
    fs.create_file("f", b"6\n").unwrap();
    let r = &server.take_requests()[0];
    let f = |r: &Received, name: &str, want: &str| assert_eq!(r.headers.value(name), want, "{name}");
    // The values are those of the AWS SDK for Go.
    f(r, "X-Amz-Checksum-Crc32c", "swIcWw==");
    f(r, "X-Amz-Sdk-Checksum-Algorithm", "CRC32C");
    f(r, "X-Amz-Content-Sha256", "06e9d52c1720fca412803e3b07c4b228ff113e303f4c7ab94665319d832bbfb7");
    f(r, "X-Amz-Storage-Class", "GLACIER");
    f(r, "X-Amz-Acl", "private");
    f(r, "X-Amz-Meta-M", "v 1");
    f(r, "X-Amz-Tagging", "a=2&t=1");
    f(r, "X-Amz-Server-Side-Encryption", "aws:kms");
    f(r, "X-Amz-Server-Side-Encryption-Aws-Kms-Key-Id", "key");
    assert!(r.headers.value("Authorization").starts_with("AWS4-HMAC-SHA256 Credential=AKID/"));
    // ETags of encrypted objects aren't md5 sums.
    assert!(fs.etag_to_md5(&hex_md5(b"")).is_empty());

    let skip = new_fs(&server, Options { skip_tagging_directive: true, ..options });
    for (dst, directive, tags) in [(&fs, "REPLACE", "a=2&t=1"), (&skip, "", "")] {
        let p = part("p", 2);
        fs.upload_part(&p, &mut &b"6\n"[..]).unwrap();
        server.take_requests();
        dst.copy_part(&fs, &p).unwrap();
        let r = &server.take_requests()[0];
        f(r, "X-Amz-Tagging-Directive", directive);
        f(r, "X-Amz-Tagging", tags);
        f(r, "X-Amz-Metadata-Directive", "REPLACE");
    }
}

#[test]
fn retries_temporary_errors() {
    let p = part("p", 1);
    let faults: Vec<(usize, fn() -> Answer)> = vec![
        (1, || error(503, "SlowDown")),
        (2, || error(400, "IncompleteBody")),
        (3, || error(429, "")),
        (4, || error(400, "ExpiredToken")),
        (5, || Answer::new(500, "not xml")),
        // Errors with the status 200.
        (7, || error(200, "InternalError")),
    ];
    let server = serve(faults);
    let fs = new_fs(&server, Options::default());
    fs.upload_part(&p, &mut &b"a"[..]).unwrap();
    assert_eq!(server.take_requests().len(), 6);
    new_fs(&server, Options { dir: "copy".into(), ..Options::default() }).copy_part(&fs, &p).unwrap();
    assert_eq!(server.take_requests().len(), 2);

    let server = Server::start(|_| error(503, "SlowDown"));
    let err = format!("{:#}", new_fs(&server, Options::default()).has_file("f").unwrap_err());
    let want = "operation error S3: GetObject, exceeded maximum number of attempts, 10, https response error StatusCode: 503, RequestID: RID, HostID: HID, api error SlowDown: msg";
    assert!(err.ends_with(want), "{err}");
    assert_eq!(server.take_requests().len(), 10);

    let server = Server::start(|_| error(403, "AccessDenied"));
    let err = format!("{:#}", new_fs(&server, Options::default()).has_file("f").unwrap_err());
    let want = r#"cannot open "f" at S3{bucket: "b", dir: "d/"} (remote path "d/f"): operation error S3: GetObject, https response error StatusCode: 403, RequestID: RID, HostID: HID, AccessDenied: msg"#;
    assert_eq!(err, want);
    assert_eq!(server.take_requests().len(), 1);
}

#[test]
fn aborts_failed_multipart_uploads() {
    let server = serve(vec![(3, || error(400, "BadDigest"))]);
    let fs = new_fs(&server, Options::default());
    let data = vec![1; 2 * UPLOAD_PART_SIZE];
    let err = format!("{:#}", fs.upload_part(&part("p", data.len()), &mut &data[..]).unwrap_err());
    assert!(err.contains("upload multipart failed, upload id: u+1, cause: operation error S3: UploadPart, "), "{err}");
    let last = server.take_requests().pop().unwrap();
    assert_eq!((last.method.as_str(), last.query.get("uploadId")), ("DELETE", "u+1"));
}

#[test]
fn rejects_broken_listings() {
    let f = |body: &'static str, want: &str| {
        let server = Server::start(move |_| Answer::new(200, body));
        let err = new_fs(&server, Options { dir: "d".into(), ..Options::default() }).list_parts().unwrap_err();
        assert!(format!("{err:#}").contains(want), "{err:#}");
    };
    f("<R><Contents><Key>other/x</Key><Size>1</Size></Contents></R>", "unexpected prefix for s3 key");
    let name = "0000000000000001_0000000000000000_0000000000000001";
    let body = format!("<R><Contents><Key>d/x/{name}</Key><Size>-1</Size></Contents></R>");
    f(body.leak(), "cannot parse the size");
    f(
        "<R><IsTruncated>true</IsTruncated><NextContinuationToken>t</NextContinuationToken></R>",
        "returned the same page again",
    );
}

#[test]
fn stop_interrupts_requests() {
    let (tx, rx) = crossbeam_channel::bounded::<()>(0);
    let server = Server::start(move |_| {
        let _ = rx.recv();
        Answer::new(200, "")
    });
    let fs = new_fs(&server, Options::default());
    let start = Instant::now();
    std::thread::scope(|s| {
        s.spawn(|| {
            while server.take_requests().is_empty() {
                std::thread::sleep(Duration::from_millis(1));
            }
            fs.must_stop();
        });
        let err = format!("{:#}", fs.has_file("f").unwrap_err());
        assert!(err.ends_with("operation error S3: GetObject, canceled, context canceled"), "{err}");
    });
    assert!(start.elapsed() < Duration::from_secs(20));
    drop(tx);
}

#[test]
fn endpoints_of_buckets() {
    let f = |bucket: &str, custom: &str, path_style: bool, want: &str| {
        let endpoint = Endpoint::new(bucket, "eu-west-1", custom, path_style).unwrap();
        assert_eq!(endpoint.url("k/a b", "x=1").unwrap().to_string(), format!("{want}/k/a%20b?x=1"));
    };
    f("buck", "", false, "https://buck.s3.eu-west-1.amazonaws.com");
    f("dotted.buck", "", false, "https://s3.eu-west-1.amazonaws.com/dotted.buck");
    f("Upper", "", false, "https://s3.eu-west-1.amazonaws.com/Upper");
    f("buck", "http://minio:9000", true, "http://minio:9000/buck");
    f("buck", "http://minio:9000/", false, "http://buck.minio:9000");
    f("dotted.buck", "http://minio:9000", false, "http://dotted.buck.minio:9000");
    f("buck", "http://127.0.0.1:9000/pre/", false, "http://127.0.0.1:9000/pre/buck");
    for custom in ["minio:9000", "127.0.0.1:9000", "ftp://x", "http://u:topsecret@ho st"] {
        let err = Endpoint::new("buck", "r", custom, true).unwrap_err().to_string();
        assert!(err.ends_with("` was not a valid URI") && !err.contains("topsecret"), "{err}");
    }
    let cn = Endpoint::new("buck", "cn-north-1", "", false).unwrap();
    assert_eq!(cn.url("", "").unwrap().to_string(), "https://buck.s3.cn-north-1.amazonaws.com.cn/");
}

#[test]
fn validates_options() {
    let f = |options: Options, want: &str| {
        let err = Fs::with_env(&Context::default(), options, &test_env).map(drop).unwrap_err();
        assert!(format!("{err:#}").starts_with(want), "{err:#}");
    };
    let o = Options::default;
    f(
        Options { storage_class: "x".into(), ..o() },
        r#"unsupported S3 storage class "x". Supported values: [STANDARD "#,
    );
    f(Options { acl: "x".into(), ..o() }, r#"unsupported S3 object ACL "x". Supported values: [private public-read "#);
    f(Options { sse_algorithm: "x".into(), ..o() }, r#"unsupported S3 server-side algorithm "x". Supported "#);
    f(Options { checksum_algorithm: "x".into(), ..o() }, r#"unsupported S3 checksum algorithm "x". Supported "#);
    f(Options { checksum_algorithm: "MD5".into(), ..o() }, "unknown checksum algorithm, MD5");
    f(Options { profile_name: "x".into(), ..o() }, "cannot load S3 config: failed to get shared config profile, x");
}

#[test]
fn etag_is_md5_only_for_hex() {
    let server = serve(Vec::new());
    let fs = new_fs(&server, Options::default());
    assert_eq!(fs.etag_to_md5("\"00ff0000000000000000000000000001\""), [&[0, 255][..], &[0; 13], &[1]].concat());
    for etag in ["", "\"\"", "00ff", "00ff0000000000000000000000000001-2", "zzff0000000000000000000000000001"] {
        assert!(fs.etag_to_md5(etag).is_empty(), "{etag}");
    }
    assert!(fs.etag_to_md5(&"ü".repeat(16)).is_empty());
}

#[test]
fn accepts_text_for_operations_without_data() {
    // As the AWS SDK for Go does.
    let server = Server::start(|_| Answer::new(200, "OK"));
    let fs = new_fs(&server, Options::default());
    fs.create_file("f", b"x").unwrap();
    fs.delete_part(&part("p", 1)).unwrap();
    assert_eq!(server.take_requests().len(), 2);
    let err = fs.list_parts().unwrap_err().to_string();
    assert_eq!(err, "missing the listing in the response of the storage");
}

#[test]
fn names_errors_after_their_status() {
    let f = |status: u16, want: &str| {
        let server = Server::start(move |_| Answer::new(status, "plain error"));
        let err = format!("{:#}", new_fs(&server, Options::default()).has_file("f").unwrap_err());
        // These are the texts of the official vmbackup.
        assert!(err.ends_with(&format!("StatusCode: {status}, RequestID: , HostID: , {want}")), "{err}");
    };
    f(403, "api error Forbidden: Forbidden");
    f(404, "NotFound: Not Found");
}

#[test]
fn does_not_retry_unparsable_responses() {
    let server = Server::start(|_| Answer::new(200, "<html><br></html>"));
    let fs = new_fs(&server, Options::default());
    for result in [fs.list_parts().map(drop), fs.create_file("f", b"x"), fs.delete_part(&part("p", 1))] {
        let err = format!("{:#}", result.unwrap_err());
        assert!(err.contains("StatusCode: 200, RequestID: , HostID: , deserialization failed, XML"), "{err}");
    }
    assert_eq!(server.take_requests().len(), 3);
}

#[test]
fn never_deletes_the_bucket() {
    // A request without a key would address the bucket itself.
    let server = Server::start(|_| {
        Answer::new(200, "<ListVersionsResult><Version><VersionId>v</VersionId></Version></ListVersionsResult>")
    });
    let fs = new_fs(&server, Options::default());
    let err = format!("{:#}", fs.delete_object_with_versions("d/p").unwrap_err());
    assert!(err.contains("missing the key of a version"), "{err}");
    assert!(server.take_requests().iter().all(|r| r.method == "GET"));
}
