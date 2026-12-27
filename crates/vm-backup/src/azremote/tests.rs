use std::collections::HashMap;

use md5::Digest;
use parking_lot::Mutex;

use super::*;
use crate::testutil::{Answer, Received, Server};

type Vars = HashMap<&'static str, String>;

fn with_vars(vars: &[(&'static str, &str)]) -> Result<Fs> {
    let vars: Vars = vars.iter().map(|(k, v)| (*k, (*v).to_owned())).collect();
    let env = |name: &str| vars.get(name).filter(|v| !v.is_empty()).cloned();
    Fs::with_env(&Context::default(), "", "foo", BTreeMap::new(), &env)
}

#[test]
fn clean_directory() {
    let f = |dir: &str, exp: &str| assert_eq!(super::clean_directory(dir), exp);
    f("/foo/", "foo/");
    f("//foo/", "foo/");
    f("foo", "foo/");
}

#[test]
fn fs_init_failure() {
    let f = |vars: &[(&'static str, &str)], err_str_expected: &str| {
        let err = format!("{:#}", with_vars(vars).map(drop).unwrap_err());
        assert!(err.contains(err_str_expected), "expecting {err_str_expected:?} in the error {err:?}");
    };

    f(&[], "failed to detect credentials for AZBlob");

    f(&[("AZURE_STORAGE_ACCOUNT_NAME", "test")], "failed to detect credentials for AZBlob");

    f(&[("AZURE_STORAGE_ACCOUNT_NAME", ""), ("AZURE_STORAGE_ACCOUNT_KEY", "!")], "missing AZURE_STORAGE_ACCOUNT_NAME");

    f(
        &[("AZURE_STORAGE_ACCOUNT_NAME", "foo"), ("AZURE_STORAGE_ACCOUNT_KEY", "!")],
        "failed to create Shared Key credentials",
    );

    f(&[("AZURE_STORAGE_ACCOUNT_CONNECTION_STRING", "foobar")], "connection string is either blank or malformed");

    f(
        &[
            ("AZURE_STORAGE_ACCOUNT_CONNECTION_STRING", "teapot"),
            ("AZURE_STORAGE_ACCOUNT_NAME", "test"),
            ("AZURE_STORAGE_ACCOUNT_KEY", "dGVhcG90Cg=="),
        ],
        "connection string is either blank or malformed",
    );

    f(&[("AZURE_USE_DEFAULT_CREDENTIAL", "true")], "missing AZURE_STORAGE_ACCOUNT_NAME");
}

#[test]
fn fs_init_success() {
    let f = |vars: &[(&'static str, &str)], url: &str| {
        let fs = with_vars(vars).unwrap();
        assert_eq!(fs.api.url("a/b", "").to_string(), url);
    };

    f(
        &[(
            "AZURE_STORAGE_ACCOUNT_CONNECTION_STRING",
            "BlobEndpoint=https://test.blob.core.windows.net/;SharedAccessSignature=",
        )],
        "https://test.blob.core.windows.net//a%2Fb",
    );

    f(
        &[("AZURE_STORAGE_ACCOUNT_NAME", "test"), ("AZURE_STORAGE_ACCOUNT_KEY", "dGVhcG90Cg==")],
        "https://test.blob.core.windows.net//a%2Fb",
    );

    f(
        &[("AZURE_USE_DEFAULT_CREDENTIAL", "true"), ("AZURE_STORAGE_ACCOUNT_NAME", "test")],
        "https://test.blob.core.windows.net//a%2Fb",
    );

    f(
        &[
            ("AZURE_STORAGE_ACCOUNT_NAME", "test"),
            ("AZURE_STORAGE_ACCOUNT_KEY", "dGVhcG90Cg=="),
            ("AZURE_STORAGE_DOMAIN", "foo.bar"),
        ],
        "https://test.foo.bar//a%2Fb",
    );
}

/// The data of a blob with its Content-MD5.
type Store = Mutex<BTreeMap<String, (Vec<u8>, String)>>;

fn error(status: u16, code: &str) -> Answer {
    Answer::new(status, format!("<Error><Code>{code}</Code></Error>")).with_header("x-ms-error-code", code)
}

/// Answers a request for the container `c`. The listings have two blobs per page, and a copy ends with `copy_status`
/// after two polls.
fn answer(store: &Store, state: &Mutex<(BTreeMap<String, Vec<u8>>, u32)>, copy_status: &str, r: &Received) -> Answer {
    assert_eq!(r.query.get("sig"), "TOP=SECRET");
    let name = r.path.strip_prefix("/c").unwrap().trim_start_matches('/').to_owned();
    let mut store = store.lock();
    let mut state = state.lock();
    match (r.method.as_str(), r.query.get("comp")) {
        ("GET", "list") => {
            let start = r.query.get("marker").parse().unwrap_or(0);
            let all: Vec<_> = store.iter().filter(|(k, _)| k.starts_with(r.query.get("prefix"))).collect();
            let blobs = all.iter().skip(start).take(2).map(|(k, (data, md5))| {
                let (k, size) = (k.replace('&', "&amp;"), data.len());
                format!("<Blob><Name>{k}</Name><Properties><Content-Length>{size}</Content-Length><Content-MD5>{md5}</Content-MD5></Properties></Blob>")
            });
            let blobs: String = blobs.collect();
            let next = if start + 2 < all.len() { (start + 2).to_string() } else { String::new() };
            Answer::new(
                200,
                format!(
                    "\u{feff}<?xml version=\"1.0\"?><EnumerationResults><Blobs>{blobs}</Blobs><NextMarker>{next}</NextMarker></EnumerationResults>"
                ),
            )
        }
        ("PUT", "block") => {
            state.0.insert(r.query.get("blockid").to_owned(), r.body.clone());
            Answer::new(201, "")
        }
        ("PUT", "blocklist") => {
            let list = xml::parse(&r.body).unwrap();
            let data = list.children_named("Latest").flat_map(|id| state.0[&id.text].clone()).collect();
            state.0.clear();
            store.insert(name, (data, String::new()));
            Answer::new(201, "")
        }
        ("PUT", "metadata") => Answer::new(if store.contains_key(&name) { 200 } else { 404 }, ""),
        ("PUT", _) if r.headers.contains("x-ms-copy-source") => {
            let src = Url::parse(r.headers.value("x-ms-copy-source")).unwrap();
            let blob = store[src.path.strip_prefix("/c/").unwrap()].clone();
            store.insert(name, blob);
            state.1 = 2;
            Answer::new(202, "")
        }
        ("PUT", _) => {
            assert_eq!(r.headers.value("x-ms-blob-type"), "BlockBlob");
            let md5 = STANDARD.encode(md5::Md5::digest(&r.body));
            store.insert(name, (r.body.clone(), md5));
            Answer::new(201, "")
        }
        (_, _) if !store.contains_key(&name) => error(404, "BlobNotFound"),
        ("DELETE", _) => {
            store.remove(&name);
            Answer::new(202, "")
        }
        ("HEAD", _) => {
            state.1 = state.1.saturating_sub(1);
            let status = if state.1 > 0 { "pending" } else { copy_status };
            Answer::new(200, "").with_header("x-ms-copy-status", status)
        }
        _ => Answer::new(200, store[&name].0.clone()),
    }
}

fn serve(copy_status: &'static str) -> Server {
    let (store, state) = (Store::default(), Mutex::default());
    Server::start(move |r| answer(&store, &state, copy_status, r))
}

fn new_fs(url: &str, dir: &str, metadata: BTreeMap<String, String>) -> Fs {
    let s = format!("BlobEndpoint={url};SharedAccessSignature=sv=1&sig=TOP%3DSECRET");
    let env = |name: &str| (name == "AZURE_STORAGE_ACCOUNT_CONNECTION_STRING").then(|| s.clone());
    let mut fs = Fs::with_env(&Context::default(), "c", dir, metadata, &env).unwrap();
    fs.api.backoff_unit = Duration::from_micros(10);
    fs.copy_poll_interval = Duration::from_micros(10);
    fs
}

fn part(path: &str, size: usize) -> Part {
    Part { path: path.into(), file_size: size as u64, size: size as u64, ..Part::default() }
}

#[test]
fn stores_parts_and_files() {
    let server = serve("success");
    let fs = new_fs(&server.url, "/dir/a", BTreeMap::new());
    assert_eq!(fs.to_string(), r#"AZBlob{container: "c", dir: "dir/a/"}"#);
    let big: Vec<u8> = (0..2 * BLOCK_SIZE + 7).map(|i| (i % 249) as u8).collect();
    let objects: [(&str, &[u8]); 5] = [
        ("x/parts.json", b"[1]"),
        ("x/empty", b""),
        ("x/we ird+&%2F", b"w"),
        ("x/exact", &big[..BLOCK_SIZE]),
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

    let parts: BTreeMap<_, _> = fs.list_parts().unwrap().into_iter().map(|p| (p.path.clone(), p)).collect();
    assert_eq!(parts.len(), 6);
    assert_eq!(parts["x/parts.json"].md5, md5::Md5::digest(b"[1]").to_vec());
    assert!(parts["x/big"].md5.is_empty() && parts["x/exact"].md5.is_empty());

    let metadata = BTreeMap::from([("m".to_owned(), "v 1".to_owned())]);
    let copy = new_fs(&server.url, "copy", metadata);
    for (path, data) in objects {
        assert_eq!(parts[path].actual_size, data.len() as u64);
        let p = part(path, data.len());
        server.take_requests();
        copy.copy_part(&fs, &p).unwrap();
        let last = server.take_requests().pop().unwrap();
        assert_eq!((last.query.get("comp"), last.headers.value("x-ms-meta-m")), ("metadata", "v 1"));
        let mut out = Vec::new();
        copy.download_part(&p, &mut out).unwrap();
        assert!(out == data, "{path}");
        copy.delete_part(&p).unwrap();
        assert!(copy.download_part(&p, &mut out).is_err());
    }
    copy.delete_file("missing").unwrap();
    let other = crate::fsremote::Fs { dir: "/x".into() };
    let err = copy.copy_part(&other, &part("x", 1)).unwrap_err().to_string();
    assert!(err.ends_with("both of them must be AZBlob"), "{err}");
}

#[test]
fn reports_failed_copies() {
    let server = serve("aborted");
    let fs = new_fs(&server.url, "d", BTreeMap::new());
    let p = part("p", 1);
    fs.upload_part(&p, &mut &b"x"[..]).unwrap();
    let err = new_fs(&server.url, "e", BTreeMap::new()).copy_part(&fs, &p).unwrap_err().to_string();
    assert!(err.contains(r#"failed: expected status "success", received "aborted" (description: "")"#), "{err}");
}

#[test]
fn retries_temporary_errors_and_hides_signatures() {
    let count = Mutex::new(0);
    let server = Server::start(move |_| {
        *count.lock() += 1;
        if *count.lock() < 4 { error(503, "ServerBusy") } else { Answer::new(201, "") }
    });
    new_fs(&server.url, "d", BTreeMap::new()).create_file("f", b"x").unwrap();
    assert_eq!(server.take_requests().len(), 4);

    let server = Server::start(|_| error(503, "ServerBusy"));
    assert!(new_fs(&server.url, "d", BTreeMap::new()).create_file("f", b"x").is_err());
    assert_eq!(server.take_requests().len(), 11);

    let detail = "<Error><Code>AuthenticationFailed</Code><AuthenticationErrorDetail>TOP=SECRET</AuthenticationErrorDetail></Error>";
    hides_signatures(detail);
    // As for the header `x-ms-copy-source`.
    hides_signatures("<Error><Code>X</Code><HeaderValue>https://h/c/x?sv=1&amp;sig=TOP%3DSECRET</HeaderValue></Error>");
}

fn hides_signatures(detail: &'static str) {
    let server = Server::start(move |_| Answer::new(403, detail));
    let fs = new_fs(&server.url, "d", BTreeMap::new());
    let p = part("p", 1);
    let errors = [
        fs.has_file("f").map(drop),
        fs.create_file("f", b""),
        fs.read_file("f").map(drop),
        fs.list_parts().map(drop),
        fs.delete_part(&p),
        fs.upload_part(&p, &mut &b"x"[..]),
        fs.download_part(&p, &mut Vec::new()),
        fs.copy_part(&fs, &p),
    ];
    for result in errors {
        let err = format!("{:#}", result.unwrap_err());
        assert!(err.contains("RESPONSE 403: 403 Forbidden\nERROR CODE"), "{err}");
        assert!(!err.contains("SECRET"), "{err}");
    }
    // The transport names the URL.
    let err = format!("{:#}", new_fs("http://127.0.0.1:1", "d", BTreeMap::new()).has_file("f").unwrap_err());
    assert!(err.contains("127.0.0.1:1") && !err.contains("SECRET"), "{err}");
}

#[test]
fn token_errors_are_not_retried() {
    let server = Server::start(|_| Answer::new(401, r#"{"error":"invalid_client"}"#));
    let vars: Vars = [
        ("AZURE_USE_DEFAULT_CREDENTIAL", "true"),
        ("AZURE_STORAGE_ACCOUNT_NAME", "acc"),
        ("AZURE_TOKEN_CREDENTIALS", "EnvironmentCredential"),
        ("AZURE_AUTHORITY_HOST", &server.url),
        ("AZURE_TENANT_ID", "t"),
        ("AZURE_CLIENT_ID", "id"),
        ("AZURE_CLIENT_SECRET", "TOPSECRET"),
    ]
    .iter()
    .map(|(k, v)| (*k, (*v).to_owned()))
    .collect();
    let env = |name: &str| vars.get(name).cloned();
    let mut fs = Fs::with_env(&Context::default(), "c", "d", BTreeMap::new(), &env).unwrap();
    fs.api.backoff_unit = Duration::from_micros(10);
    let err = format!("{:#}", fs.has_file("f").unwrap_err());
    assert!(err.contains("failed to acquire a token") && !err.contains("TOPSECRET"), "{err}");
    assert_eq!(server.take_requests().len(), 1);
}

#[test]
fn too_long_retry_after_is_an_error() {
    let server = Server::start(|_| error(503, "ServerBusy").with_header("Retry-After", "3600"));
    let mut fs = new_fs(&server.url, "d", BTreeMap::new());
    fs.api.backoff_unit = Duration::from_secs(4);
    let ctx = fs.api.http.ctx.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(10));
        ctx.cancel();
    });
    let err = format!("{:#}", fs.create_file("f", b"x").unwrap_err());
    assert!(err.contains("RESPONSE 503"), "{err}");
    assert_eq!(server.take_requests().len(), 1);
}

#[test]
fn rejects_unexpected_success_statuses() {
    // E.g. the login page of a proxy must not count as a stored blob.
    let server = Server::start(|_| Answer::new(200, "<html/>"));
    let fs = new_fs(&server.url, "d", BTreeMap::new());
    let big = vec![1; BLOCK_SIZE + 1];
    let results = [
        fs.create_file("f", b"x"),
        fs.upload_part(&part("p", 1), &mut &b"x"[..]),
        fs.upload_part(&part("p", big.len()), &mut &big[..]),
        fs.delete_part(&part("p", 1)),
        fs.copy_part(&fs, &part("p", 1)),
    ];
    for result in results {
        let err = format!("{:#}", result.unwrap_err());
        assert!(err.contains("RESPONSE 200: 200 OK\nERROR CODE UNAVAILABLE"), "{err}");
        assert_eq!(err.matches("RESPONSE").count(), 1);
    }
    assert_eq!(server.take_requests().len(), 5);
}
