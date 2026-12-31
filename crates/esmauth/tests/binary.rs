//! Runs the vmauth binary. The cases follow Go's `apptest/tests/vmauth_routing_test.go`.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use esm_testutil::process;

const BINARY: &str = env!("CARGO_BIN_EXE_esmauth");
/// `user:password`
const BASIC_AUTH: &str = "Authorization: Basic dXNlcjpwYXNzd29yZA==\r\n";

/// Answers every request with 200 and counts them.
fn backend() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let count = Arc::new(AtomicUsize::new(0));
    std::thread::spawn({
        let count = Arc::clone(&count);
        move || {
            for conn in listener.incoming().map_while(Result::ok) {
                let mut conn = BufReader::new(conn);
                let mut line = String::new();
                while conn.read_line(&mut line).is_ok_and(|n| n > 2) {
                    line.clear();
                }
                count.fetch_add(1, Ordering::SeqCst);
                let _ = conn.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        }
    });
    (url, count)
}

struct Vmauth {
    child: Child,
    /// In the order of their log messages.
    addrs: Vec<SocketAddr>,
}

impl Vmauth {
    /// Starts vmauth and waits for `servers` listeners.
    fn start(config: &Path, flags: &[&str], servers: usize) -> Self {
        let mut child = process::interruptible(&mut Command::new(BINARY))
            .arg(format!("-auth.config={}", config.display()))
            .args(flags)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut log = BufReader::new(child.stderr.take().unwrap());
        let mut addrs = Vec::new();
        while addrs.len() < servers {
            let mut line = String::new();
            assert!(log.read_line(&mut line).unwrap() > 0, "vmauth has exited");
            if let Some((_, addr)) = line.split_once("started server at http://") {
                addrs.push(addr.trim_end().trim_end_matches('/').parse().unwrap());
            }
        }
        // The pipe must not fill up.
        std::thread::spawn(move || std::io::copy(&mut log, &mut std::io::sink()));
        Vmauth { child, addrs }
    }

    /// Reloads the config with SIGHUP, or over HTTP if there is no such signal.
    fn reload(&self) {
        #[cfg(unix)]
        process::signal(&self.child, esm_runtime::procutil::SIGHUP);
        #[cfg(windows)]
        assert_eq!(get(self.addrs[0], "/-/reload", "").0, 200);
    }

    /// Stops vmauth and checks its exit code.
    fn stop(mut self) {
        process::interrupt(&self.child);
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Vmauth {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn get(addr: SocketAddr, path: &str, headers: &str) -> (u16, String) {
    let mut conn = TcpStream::connect(addr).unwrap();
    write!(conn, "GET {path} HTTP/1.1\r\nHost: h\r\nConnection: close\r\n{headers}\r\n").unwrap();
    let mut response = Vec::new();
    conn.read_to_end(&mut response).unwrap();
    let response = String::from_utf8_lossy(&response).into_owned();
    (response.split(' ').nth(1).unwrap().parse().unwrap(), response)
}

#[test]
fn router_reloads_the_config_on_sighup() {
    let (url, count) = backend();
    let (unauthorized_url, unauthorized_count) = backend();
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("auth.yml");
    let users = format!("users:\n- {{name: user1, username: user, password: password, url_prefix: '{url}'}}\n");
    let paths = "['/backend/health', '/backend/ready']";
    let unauthorized =
        format!("unauthorized_user:\n  url_map:\n  - src_paths: {paths}\n    url_prefix: {unauthorized_url}\n");
    std::fs::write(&config, users + &unauthorized).unwrap();
    let esmauth = Vmauth::start(&config, &["-httpListenAddr=127.0.0.1:0"], 1);
    let addr = esmauth.addrs[0];
    let counts = || (count.load(Ordering::SeqCst), unauthorized_count.load(Ordering::SeqCst));

    assert_eq!(get(addr, "/backend/api", BASIC_AUTH).0, 200);
    assert_eq!(counts(), (1, 0));
    assert_eq!(get(addr, "/backend/health", "").0, 200);
    assert_eq!(counts(), (1, 1));

    // remove unauthorized section and proxy only specified path for authorized
    let new_config = format!(
        "users:\n- name: user1\n  username: user\n  password: password\n  url_map:\n  - src_paths: ['/backend/health']\n    url_prefix: {url}\n"
    );
    std::fs::write(&config, new_config).unwrap();
    esmauth.reload();
    let start = Instant::now();
    while !get(addr, "/metrics", "").1.contains("\nvmauth_config_last_reload_total 1\n") {
        assert!(start.elapsed() < Duration::from_secs(20), "the config wasn't reloaded");
        std::thread::sleep(Duration::from_millis(50));
    }

    // Go's vmauth doesn't link the code of these metrics.
    let metrics = get(addr, "/metrics", "").1;
    for name in ["vm_concurrent_insert_", "vm_zstd_block_", "vm_rejected_conns_total"] {
        assert!(!metrics.contains(name), "{name}");
    }

    // ensure unauthorized requests no longer served. The reload is counted before it is done.
    let mut unauthorized = 1;
    while get(addr, "/backend/health", "").0 == 200 {
        unauthorized += 1;
        assert!(start.elapsed() < Duration::from_secs(20), "the config wasn't reloaded");
    }
    assert_eq!(get(addr, "/backend/health", "").0, 401);
    assert_eq!(counts(), (1, unauthorized));
    assert_eq!(get(addr, "/backend/health", BASIC_AUTH).0, 200);
    assert_eq!(counts(), (2, unauthorized));
    // url path is missing at proxy configuration
    assert_eq!(get(addr, "/backend", BASIC_AUTH).0, 400);
    assert_eq!(counts(), (2, unauthorized));

    // An invalid config leaves the previous one in place.
    std::fs::write(&config, "foo: bar").unwrap();
    esmauth.reload();
    let start = Instant::now();
    while !get(addr, "/metrics", "").1.contains("\nvmauth_config_last_reload_errors_total 1\n") {
        assert!(start.elapsed() < Duration::from_secs(20), "the reload didn't fail");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(get(addr, "/backend/health", BASIC_AUTH).0, 200);
    esmauth.stop();
}

#[test]
fn internal_routes_move_to_their_own_address() {
    let (url, count) = backend();
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("auth.yml");
    std::fs::write(&config, format!("unauthorized_user:\n  url_prefix: {url}\n")).unwrap();
    let flags = ["-httpListenAddr=127.0.0.1:0", "-httpInternalListenAddr=127.0.0.2:0", "-flagsAuthKey=protected"];
    let esmauth = Vmauth::start(&config, &flags, 2);
    let (public, private) = (esmauth.addrs[0], esmauth.addrs[1]);

    // built-in http server must reject request, since it protected with authKey
    assert_eq!(get(private, "/flags", "").0, 401);
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert_eq!(get(public, "/flags", "").0, 200);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(get(private, "/unknown", "").0, 400);
    esmauth.stop();
}

#[test]
fn auth_keys_override_basic_auth() {
    let (url, count) = backend();
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("auth.yml");
    let paths = "['/backend/health', '/backend/ready']";
    let content = format!("unauthorized_user:\n  url_map:\n  - src_paths: {paths}\n    url_prefix: {url}\n");
    std::fs::write(&config, content).unwrap();
    let flags = [
        "-httpListenAddr=127.0.0.1:0",
        "--reloadAuthKey=key",
        "--pprofAuthKey=key",
        "--metricsAuthKey=key",
        "--httpAuth.username=user",
        "--httpAuth.password=password",
    ];
    let esmauth = Vmauth::start(&config, &flags, 1);
    let addr = esmauth.addrs[0];
    for path in ["/metrics", "/debug/pprof/heap", "/debug/pprof/cmdline", "/-/reload"] {
        // The allocator has no profiles on Windows.
        let want = if cfg!(windows) && path == "/debug/pprof/heap" { 500 } else { 200 };
        assert_eq!(get(addr, &format!("{path}?authKey=key"), "").0, want, "{path}");
        assert_eq!(get(addr, path, "").0, 401, "{path}");
        assert_eq!(get(addr, path, BASIC_AUTH).0, 401, "{path}");
    }
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert_eq!(get(addr, "/backend/health", BASIC_AUTH).0, 200);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    esmauth.stop();
}

#[test]
fn dry_run_checks_the_config() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("auth.yml");
    let run = |content: &str| {
        std::fs::write(&config, content).unwrap();
        let output = Command::new(BINARY).arg("-dryRun").arg(format!("-auth.config={}", config.display())).output();
        let output = output.unwrap();
        (output.status.success(), String::from_utf8(output.stderr).unwrap())
    };
    assert!(run("unauthorized_user:\n  url_prefix: http://a\n").0);
    let (is_ok, log) = run("users:\n- username: a\n");
    assert!(!is_ok);
    assert!(log.contains("failed to parse users from auth config: missing `url_prefix` or `url_map`"), "{log}");
}
