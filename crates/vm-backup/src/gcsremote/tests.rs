use md5::Digest;
use parking_lot::Mutex;

use super::*;
use crate::testutil::{Answer, Received, Server};

type Store = Mutex<BTreeMap<String, Vec<u8>>>;

fn attrs(name: &str, data: &[u8]) -> Value {
    let md5 = STANDARD.encode(md5::Md5::digest(data));
    json!({"name": name, "size": data.len().to_string(), "md5Hash": md5, "generation": "7"})
}

fn error(status: u16, reason: &str) -> Answer {
    let error = json!({"code": status, "message": "msg", "errors": [{"reason": reason, "message": "msg"}]});
    Answer::new(status, json!({ "error": error }).to_string())
}

fn answer_json(v: &Value) -> Answer {
    Answer::new(200, v.to_string())
}

/// The object and the data of the single resumable upload.
type Upload = Mutex<(String, Vec<u8>)>;

/// Answers a request for a chunk of an upload. Takes at most 10 MiB of a chunk at once.
fn answer_chunk(store: &Store, upload: &Upload, r: &Received) -> Answer {
    let mut upload = upload.lock();
    let range = r.headers.value("Content-Range").strip_prefix("bytes ").unwrap();
    let (range, total) = range.split_once('/').unwrap();
    if let Some((first, last)) = range.split_once('-') {
        let (first, last): (usize, usize) = (first.parse().unwrap(), last.parse().unwrap());
        assert_eq!((first, last + 1 - first), (upload.1.len(), r.body.len()));
        upload.1.extend_from_slice(&r.body[..r.body.len().min(10 << 20)]);
    }
    if total.parse() == Ok(upload.1.len()) {
        let mut crc = Crc32c::default();
        crc.update(&upload.1);
        assert_eq!(r.headers.value("X-Goog-Hash"), format!("crc32c={}", crc.base64()));
        let (name, data) = std::mem::take(&mut *upload);
        let answer = answer_json(&attrs(&name, &data));
        store.lock().insert(name, data);
        return answer;
    }
    Answer::new(200, "")
        .with_header("X-Http-Status-Code-Override", "308")
        .with_header("Range", format!("bytes=0-{}", upload.1.len() - 1))
}

/// Answers a request for the bucket `b`. The listings have two objects per page.
fn answer(store: &Store, upload: &Upload, r: &Received) -> Answer {
    if r.path == "/session" {
        return answer_chunk(store, upload, r);
    }
    if r.query.get("uploadType") == "resumable" {
        *upload.lock() = (r.query.get("name").to_owned(), Vec::new());
        return Answer::new(200, "").with_header("Location", format!("http://{}/session", r.headers.value("X-Host")));
    }
    let mut store = store.lock();
    if r.query.get("uploadType") == "multipart" {
        let boundary = r.headers.value("Content-Type").split_once("boundary=").unwrap().1;
        let body = r.body.strip_prefix(format!("--{boundary}\r\n").as_bytes()).unwrap();
        let body = body.strip_suffix(format!("\r\n--{boundary}--\r\n").as_bytes()).unwrap();
        let separator = format!("\r\n--{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n");
        let at = body.windows(separator.len()).position(|w| w == separator.as_bytes()).unwrap();
        let meta = body[..at].strip_prefix(b"Content-Type: application/json\r\n\r\n").unwrap();
        let meta: Value = serde_json::from_slice(meta).unwrap();
        let data = &body[at + separator.len()..];
        assert_eq!(meta["crc32c"], crate::checksum::checksum("CRC32C", data).unwrap());
        store.insert(meta["name"].as_str().unwrap().to_owned(), data.to_vec());
        return answer_json(&attrs("x", data));
    }
    let Some(path) = r.path.strip_prefix("/storage/v1/b/b/o") else {
        let Some(data) = store.get(r.path.strip_prefix("/b/").unwrap()) else {
            return Answer::new(404, "<Error/>");
        };
        let mut crc = Crc32c::default();
        crc.update(data);
        return Answer::new(200, data.clone()).with_header("X-Goog-Hash", format!("crc32c={},md5=x", crc.base64()));
    };
    if path.is_empty() {
        let start = r.query.get("pageToken").parse().unwrap_or(0);
        let all: Vec<Value> = store
            .iter()
            .filter(|(name, _)| name.starts_with(r.query.get("prefix")))
            .map(|(name, data)| attrs(name, data))
            .collect();
        let items: Vec<_> = all.iter().skip(start).take(2).collect();
        let next = if start + 2 < all.len() { (start + 2).to_string() } else { String::new() };
        return answer_json(&json!({"items": items, "nextPageToken": next}));
    }
    if let Some((src, dst)) = path[1..].split_once("/rewriteTo/b/b/o/") {
        if !r.query.has("rewriteToken") {
            return answer_json(&json!({"done": false, "rewriteToken": "t +"}));
        }
        assert_eq!(r.query.get("rewriteToken"), "t +");
        let data = store[src].clone();
        let resource = attrs(dst, &data);
        store.insert(dst.to_owned(), data);
        return answer_json(&json!({"done": true, "resource": resource}));
    }
    match (r.method.as_str(), store.contains_key(&path[1..])) {
        (_, false) => error(404, "notFound"),
        ("DELETE", _) => {
            store.remove(&path[1..]);
            Answer::new(204, "")
        }
        _ => answer_json(&attrs(&path[1..], &store[&path[1..]])),
    }
}

fn serve() -> Server {
    let (store, upload) = (Store::default(), Upload::default());
    let address = std::sync::OnceLock::new();
    Server::start(move |r| {
        // The upload URL needs the address of the server, which the requests have as their host.
        let mut r = r.clone();
        let host = address.get_or_init(|| r.host.clone());
        r.headers.set("X-Host", host);
        answer(&store, &upload, &r)
    })
}

fn new_fs(server: &Server, dir: &str, metadata: BTreeMap<String, String>) -> Fs {
    let env = |name: &str| (name == "STORAGE_EMULATOR_HOST").then(|| server.url.clone());
    let mut fs = Fs::with_env(&Context::default(), "", "b", dir, metadata, &env).unwrap();
    fs.api.backoff_unit = Duration::from_micros(10);
    fs
}

fn part(path: &str, size: usize) -> Part {
    Part { path: path.into(), file_size: size as u64, size: size as u64, ..Part::default() }
}

#[test]
fn stores_parts_and_files() {
    let server = serve();
    let fs = new_fs(&server, "//dir/a", BTreeMap::new());
    assert_eq!(fs.to_string(), r#"GCS{bucket: "b", dir: "dir/a/"}"#);
    let big: Vec<u8> = (0..2 * CHUNK_SIZE + 7).map(|i| (i % 249) as u8).collect();
    let objects: [(&str, &[u8]); 5] = [
        ("x/parts.json", b"[1]"),
        ("x/empty", b""),
        ("x/we ird+&%2F", b"w"),
        ("x/exact", &big[..CHUNK_SIZE]),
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
    let err = format!("{:#}", fs.read_file("missing").unwrap_err());
    let want = r#"cannot read "missing" at GCS{bucket: "b", dir: "dir/a/"} (remote path "dir/a/missing"): storage: object doesn't exist: googleapi: got HTTP response code 404 with body: <Error/>"#;
    assert_eq!(err, want);

    let parts: BTreeMap<_, _> = fs.list_parts().unwrap().into_iter().map(|p| (p.path.clone(), p)).collect();
    assert_eq!(parts.len(), 6);
    let copy = new_fs(&server, "copy", BTreeMap::new());
    for (path, data) in objects {
        assert_eq!((parts[path].actual_size, &parts[path].md5), (data.len() as u64, &md5::Md5::digest(data).to_vec()));
        let p = part(path, data.len());
        copy.copy_part(&fs, &p).unwrap();
        let mut out = Vec::new();
        copy.download_part(&p, &mut out).unwrap();
        assert!(out == data, "{path}");
        copy.delete_part(&p).unwrap();
        // The object may be missing.
        copy.delete_part(&p).unwrap();
        assert!(copy.download_part(&p, &mut out).is_err());
    }
    let other = crate::fsremote::Fs { dir: "/x".into() };
    assert!(copy.copy_part(&other, &part("x", 1)).unwrap_err().to_string().ends_with("both of them must be GCS"));
}

#[test]
fn sends_metadata() {
    let server = serve();
    let fs = new_fs(&server, "d", BTreeMap::from([("m".to_owned(), "v 1".to_owned())]));
    fs.create_file("f", b"x").unwrap();
    let body = server.take_requests().remove(0).body;
    assert!(String::from_utf8(body).unwrap().contains(r#""metadata":{"m":"v 1"}"#));
    let p = part("p", 1);
    fs.upload_part(&p, &mut &b"x"[..]).unwrap();
    server.take_requests();
    fs.copy_part(&fs, &p).unwrap();
    assert_eq!(server.take_requests()[0].body_str(), "{\"metadata\":{\"m\":\"v 1\"}}\n");
}

/// Answers the first requests with `faults` and the others with `last`.
fn serve_faults(faults: Vec<fn() -> Answer>, last: fn() -> Answer) -> Server {
    let faults = Mutex::new(faults.into_iter());
    Server::start(move |_| faults.lock().next().unwrap_or(last)())
}

#[test]
fn retries_temporary_errors() {
    let faults: Vec<fn() -> Answer> =
        vec![|| error(503, "backendError"), || error(429, "rateLimitExceeded"), || Answer::new(408, "")];
    let server = serve_faults(faults, || answer_json(&json!({})));
    new_fs(&server, "d", BTreeMap::new()).create_file("f", b"x").unwrap();
    assert_eq!(server.take_requests().len(), 4);

    let server = serve_faults(Vec::new(), || error(403, "forbidden"));
    let err = format!("{:#}", new_fs(&server, "d", BTreeMap::new()).create_file("f", b"x").unwrap_err());
    let want = r#"cannot upload 1 bytes to "f" at GCS{bucket: "b", dir: "d/"} (remote path "d/f"): googleapi: Error 403: msg, forbidden"#;
    assert_eq!(err, want);
    assert_eq!(server.take_requests().len(), 1);
}

/// Serves `data` by connections which close after 10 bytes.
fn serve_interrupted(data: &'static [u8], head: &'static str) -> (String, std::sync::Arc<Mutex<Vec<String>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let ranges = std::sync::Arc::<Mutex<Vec<String>>>::default();
    let log = std::sync::Arc::clone(&ranges);
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                if conn.read(&mut byte).unwrap_or(0) == 0 {
                    break;
                }
                request.push(byte[0]);
            }
            let request = String::from_utf8(request).unwrap();
            let range = request.lines().find_map(|l| l.strip_prefix("Range: ")).unwrap_or("").to_owned();
            let start = range.trim_start_matches("bytes=").trim_end_matches('-').parse().unwrap_or(0);
            let status = if start == 0 { "200 OK" } else { "206 Partial Content" };
            log.lock().push(range);
            let rest = &data[start..];
            let answer = format!("HTTP/1.1 {status}\r\n{head}Content-Length: {}\r\n\r\n", rest.len());
            let _ = conn.write_all(answer.as_bytes());
            let _ = conn.write_all(&rest[..rest.len().min(10)]);
        }
    });
    (url, ranges)
}

#[test]
fn continues_interrupted_downloads() {
    let new = |url: String| {
        let env = |name: &str| (name == "STORAGE_EMULATOR_HOST").then(|| url.clone());
        let mut fs = Fs::with_env(&Context::default(), "", "b", "d", BTreeMap::new(), &env).unwrap();
        fs.api.backoff_unit = Duration::from_micros(10);
        fs
    };
    let data = b"0123456789abcdefghijABCDE";
    let (url, ranges) = serve_interrupted(data, "X-Goog-Generation: 5\r\n");
    let mut out = Vec::new();
    new(url).download_part(&part("p", data.len()), &mut out).unwrap();
    assert_eq!(out, data);
    assert_eq!(*ranges.lock(), ["", "bytes=10-", "bytes=20-"]);

    let (url, _) = serve_interrupted(data, "X-Goog-Hash: crc32c=AAAAAA==\r\n");
    let err = format!("{:#}", new(url).download_part(&part("p", data.len()), &mut Vec::new()).unwrap_err());
    assert!(err.contains("storage: bad CRC on read: got "), "{err}");
}

#[test]
fn rejects_responses_without_the_object() {
    // E.g. the login page of a proxy must not count as a stored object.
    for body in ["<html/>", ""] {
        let server = Server::start(move |_| Answer::new(200, body));
        let fs = new_fs(&server, "d", BTreeMap::new());
        let results = [fs.create_file("f", b"x"), fs.has_file("f").map(drop), fs.list_parts().map(drop)];
        for result in results {
            let err = format!("{:#}", result.unwrap_err());
            assert!(err.contains(&format!("cannot parse the response of {} bytes", body.len())), "{err}");
        }
    }
    // The end of a resumable upload.
    let address = std::sync::OnceLock::new();
    let server = Server::start(move |r| {
        let host = address.get_or_init(|| r.host.clone());
        Answer::new(200, "<html/>").with_header("Location", format!("http://{host}/session"))
    });
    let big = vec![1; CHUNK_SIZE + 1];
    let result = new_fs(&server, "d", BTreeMap::new()).upload_part(&part("p", big.len()), &mut &big[..]);
    assert!(format!("{:#}", result.unwrap_err()).contains("cannot parse the response of 7 bytes"));
}
