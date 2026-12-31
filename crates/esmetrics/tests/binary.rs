//! The binary as a process: its flags, startup, HTTP routes, and what it leaves behind on exit.
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::net::TcpListener;
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, ChildStderr, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
use esm_runtime::procutil;
use esm_testutil::process;

fn command(args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_esmetrics"));
    c.args(args);
    c
}

fn run(args: &[&str]) -> (i32, String, String) {
    let Output { status, stdout, stderr } = command(args).output().unwrap();
    let text = |b| String::from_utf8(b).unwrap();
    (status.code().unwrap(), text(stdout), text(stderr))
}

struct Server {
    process: Child,
    addr: String,
    log: BufReader<ChildStderr>,
}

impl Drop for Server {
    fn drop(&mut self) {
        // Fails if the process has exited already.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Server {
    fn start(data: &Path, args: &[&str]) -> Self {
        Self::spawn(command(args), data)
    }

    fn spawn(mut command: Command, data: &Path) -> Self {
        let mut process = process::interruptible(&mut command)
            .arg(format!("-storageDataPath={}", data.display()))
            .args(["-httpListenAddr=127.0.0.1:0", "-retentionPeriod=100y"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let log = BufReader::new(process.stderr.take().unwrap());
        let mut server = Self { process, addr: String::new(), log };
        while server.addr.is_empty() {
            let mut line = String::new();
            assert!(server.log.read_line(&mut line).unwrap() > 0, "the server exited");
            if let Some((_, addr)) = line.split_once("started server at http://") {
                server.addr = addr.trim_end().trim_end_matches('/').to_owned();
            }
        }
        server
    }

    fn request(&self, method: &str, uri: &str, body: &str) -> String {
        let mut c = TcpStream::connect(&self.addr).unwrap();
        let len = body.len();
        write!(c, "{method} {uri} HTTP/1.1\r\nHost: h\r\nConnection: close\r\nContent-Length: {len}\r\n\r\n{body}")
            .unwrap();
        let mut response = String::new();
        c.read_to_string(&mut response).unwrap();
        response
    }

    /// Sends `form`, escaping only what the patterns of the tests need.
    fn post_form(&self, path: &str, form: &str) -> String {
        let body = form.replace('%', "%25").replace('+', "%2B").replace(' ', "%20");
        let content_type = "application/x-www-form-urlencoded";
        let len = body.len();
        let mut c = TcpStream::connect(&self.addr).unwrap();
        write!(c, "POST {path} HTTP/1.1\r\nHost: h\r\nConnection: close\r\n").unwrap();
        write!(c, "Content-Type: {content_type}\r\nContent-Length: {len}\r\n\r\n{body}").unwrap();
        let mut response = String::new();
        c.read_to_string(&mut response).unwrap();
        // Undo the escaping of JSON and HTML.
        response.replace("\\\"", "\"").replace("&#39;", "'")
    }

    /// Sends the signal. Returns the exit code and the rest of the log.
    fn stop(mut self, signal: &str) -> (Option<i32>, String) {
        #[cfg(unix)]
        process::signal(&self.process, if signal == "-TERM" { procutil::SIGTERM } else { procutil::SIGINT });
        // There is only Ctrl+Break.
        #[cfg(windows)]
        process::interrupt(&self.process);
        let _ = signal;
        let mut log = String::new();
        self.log.read_to_string(&mut log).unwrap();
        (self.process.wait().unwrap().code(), log)
    }
}

#[test]
fn informational_flags() {
    let (code, stdout, stderr) = run(&["-version"]);
    assert!(
        code == 0
            && stdout.starts_with("esmetrics-")
            && stdout.contains(include_str!("../../../UPSTREAM").lines().next().unwrap())
            && stderr.is_empty(),
        "{code} {stdout} {stderr}"
    );

    let (code, stdout, stderr) = run(&["-help"]);
    assert!(code == 0 && stderr.is_empty(), "{code} {stderr}");
    assert!(stdout.starts_with("\nesmetrics is a time series database and monitoring solution.\n"), "{stdout}");
    assert!(stdout.contains("\n  -httpListenAddr array\n"), "{stdout}");

    let (code, stdout, _) = run(&["-nosuch=1"]);
    assert!(code == 2 && stdout.starts_with("flag provided but not defined: -nosuch\n"), "{code} {stdout}");
    assert!(stdout.contains("-help\" in order to see the description for all the available flags"), "{stdout}");
}

#[test]
fn dry_run_checks_configs() {
    let (code, _, stderr) = run(&["-dryRun"]);
    assert!(code == 0 && stderr.contains("exiting with 0 status code"), "{code} {stderr}");
    for flag in ["-relabelConfig", "-streamAggr.config"] {
        let (code, _, stderr) = run(&["-dryRun", &format!("{flag}=/nonexistent")]);
        assert!(code != 0 && stderr.contains(&format!("error when checking {flag}: ")), "{code} {stderr}");
    }
}

#[test]
fn data_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join(".vm_app_running");
    let export = "/api/v1/export?match[]=foo";
    for (i, signal) in ["-INT", "-TERM"].into_iter().enumerate() {
        let s = Server::start(dir.path(), &["-graphiteListenAddr=127.0.0.1:0", "-vmselectAddr=127.0.0.1:0"]);
        assert!(marker.exists());
        if i == 0 {
            let response = s.request("POST", "/api/v1/import/prometheus", "foo{a=\"b\"} 42 1700000000000\n");
            assert!(response.starts_with("HTTP/1.1 204"), "{response}");
            s.request("POST", "/internal/force_flush", "");
        }
        let response = s.request("GET", export, "");
        let line = r#"{"metric":{"__name__":"foo","a":"b"},"values":[42],"timestamps":[1700000000000]}"#;
        assert!(response.contains(line), "{response}");
        let (code, log) = s.stop(signal);
        assert_eq!(code, Some(0), "{log}");
        assert!(log.contains("the EsMetrics has been stopped in "), "{log}");
        assert!(!marker.exists());
    }
}

#[test]
fn stores_own_metrics() {
    let dir = tempfile::tempdir().unwrap();
    let s = Server::start(dir.path(), &["-selfScrapeInterval=100ms", "-selfScrapeJob=me"]);
    let mut response = String::new();
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        s.request("POST", "/internal/force_flush", "");
        response = s.request("GET", "/api/v1/export?match[]=vm_app_uptime_seconds", "");
        if response.contains("values") {
            break;
        }
    }
    let series = r#"{"__name__":"vm_app_uptime_seconds","job":"me","instance":"self"}"#;
    assert!(response.contains(series), "{response}");
    // The official dashboards select the servers by this name.
    let metrics = s.request("GET", "/metrics", "");
    assert!(metrics.contains("vm_app_version{version=\"victoria-metrics-"), "{metrics}");
    let (code, log) = s.stop("-INT");
    assert!(code == Some(0) && log.contains("stopped self-scraping `/metrics` page"), "{log}");
}

/// An export canceled by the shutdown must not look complete to its client.
#[test]
fn shutdown_breaks_unfinished_exports() {
    let dir = tempfile::tempdir().unwrap();
    // The queries are canceled 0.8s before the end.
    let s = Server::start(dir.path(), &["-http.maxGracefulShutdownDuration=4s"]);
    // The export repeats the long label for every sample, so it's about 160 MB.
    let label = "x".repeat(4000);
    let timestamps: Vec<String> = (0..2000).map(|i| (1_700_000_000_000_i64 + i * 1000).to_string()).collect();
    let (timestamps, values) = (timestamps.join(","), vec!["1"; 2000].join(","));
    let line = |i| {
        format!(
            r#"{{"metric":{{"__name__":"foo","i":"{i}","l":"{label}"}},"values":[{values}],"timestamps":[{timestamps}]}}"#
        ) + "\n"
    };
    let response = s.request("POST", "/api/v1/import", &(0..20).map(line).collect::<String>());
    assert!(response.starts_with("HTTP/1.1 204"), "{response}");
    s.request("POST", "/internal/force_flush", "");

    let mut c = TcpStream::connect(&s.addr).unwrap();
    write!(c, "GET /api/v1/export?match[]=foo&max_rows_per_line=1 HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
    let client = thread::spawn(move || {
        // Reads slowly until the query has been canceled.
        let slow_until = Instant::now() + Duration::from_millis(3700);
        let (mut buf, mut size, mut tail) = (vec![0; 64 << 10], 0, Vec::new());
        while let Ok(n @ 1..) = c.read(&mut buf) {
            size += n;
            tail.extend_from_slice(&buf[..n]);
            tail.drain(..tail.len().saturating_sub(300));
            if Instant::now() < slow_until {
                thread::sleep(Duration::from_millis(5));
            }
        }
        (size, String::from_utf8_lossy(&tail).into_owned())
    });
    thread::sleep(Duration::from_millis(200));
    let (_, log) = s.stop("-TERM");
    let (size, tail) = client.join().unwrap();
    assert!((1 << 20..150 << 20).contains(&size), "the export wasn't canceled: {size} bytes; {log}");
    assert!(!tail.ends_with("\r\n0\r\n\r\n"), "the export looks complete: {tail}");
    assert!(tail.contains("context canceled") && tail.contains("the connection has been aborted"), "{tail}");
}

/// The Go runtime raises the soft limit to the hard one. Without this ~1000 idle connections use up the descriptors, which
/// the storage needs for its files.
#[cfg(unix)]
#[test]
fn raises_open_files_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Command::new("sh");
    c.args(["-c", "ulimit -Sn 1024 && exec \"$0\" \"$@\"", env!("CARGO_BIN_EXE_esmetrics")]);
    let s = Server::spawn(c, dir.path());
    let limits = std::fs::read_to_string(format!("/proc/{}/limits", s.process.id())).unwrap();
    let line = limits.lines().find_map(|l| l.strip_prefix("Max open files")).unwrap();
    let limits: Vec<&str> = line.split_whitespace().collect();
    assert_ne!(limits[1], "1024", "the hard limit is too low for this test");
    assert_eq!(limits[0], limits[1], "soft and hard limits");
}

/// Whether the peer has closed the connection. Nothing is ever sent by the servers here.
#[cfg(unix)]
fn is_closed(c: &TcpStream) -> bool {
    c.set_nonblocking(true).unwrap();
    !matches!((&*c).read(&mut [0]), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
}

/// The storage panics if it can't open a file, so client connections must not take all the descriptors.
#[cfg(unix)]
#[test]
fn many_connections_leave_descriptors_for_the_storage() {
    const OPEN_FILES_LIMIT: usize = 200;
    const CONNS: usize = 250;
    let ports: Vec<_> = (0..5).map(|_| TcpListener::bind("127.0.0.1:0").unwrap()).collect();
    let addrs: Vec<_> = ports.iter().map(|l| l.local_addr().unwrap().to_string()).collect();
    drop(ports);
    let flags = ["graphite", "influx", "opentsdb", "opentsdbHTTP"].map(|name| format!("-{name}ListenAddr="));
    let flags = flags.into_iter().chain(["-vmselectAddr=".to_owned()]).zip(&addrs).map(|(f, addr)| f + addr);

    let dir = tempfile::tempdir().unwrap();
    let mut command = Command::new("sh");
    command.args(["-c", &format!("ulimit -n {OPEN_FILES_LIMIT} && exec \"$0\" \"$@\"")]);
    command.arg(env!("CARGO_BIN_EXE_esmetrics")).args(flags);
    let s = Server::spawn(command, dir.path());
    for addr in addrs.iter().chain([&s.addr]) {
        // Connections aren't accepted while there are too many of them, so this one is used for all the requests.
        let mut c = BufReader::new(TcpStream::connect(&s.addr).unwrap());
        c.get_ref().set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut request = |uri: &str, body: &str| {
            write!(c.get_mut(), "POST {uri} HTTP/1.1\r\nHost: h\r\nContent-Length: {}\r\n\r\n{body}", body.len())
                .unwrap();
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                assert!(c.read_line(&mut head).unwrap() > 0, "{addr}: the connection is closed after {head:?}");
            }
            let length =
                head.lines().find_map(|l| l.strip_prefix("Content-Length: ")).map_or(0, |n| n.parse().unwrap());
            let mut body = vec![0; length];
            c.read_exact(&mut body).unwrap();
            assert!(head.starts_with("HTTP/1.1 20"), "{addr}: {head}");
        };
        request("/api/v1/import/prometheus", "foo 1\n");

        let conns: Vec<_> = (0..CONNS).map(|_| TcpStream::connect(addr).unwrap()).collect();
        // Let the server accept all of them. It closes idle ones only after 5 seconds.
        thread::sleep(Duration::from_secs(1));
        let open = conns.iter().filter(|c| !is_closed(c)).count();
        assert!((10..=OPEN_FILES_LIMIT / 2).contains(&open), "{addr}: {open} connections are open");
        // This creates files.
        request("/api/v1/import/prometheus", "foo 2\n");
        request("/internal/force_flush", "");
        drop(conns);
        // Wait until the connections are closed on the other side.
        thread::sleep(Duration::from_millis(500));
    }
    let metrics = s.request("GET", "/metrics", "");
    let rejected = metrics.lines().find_map(|l| l.strip_prefix("vm_rejected_conns_total{reason=\"too_many_conns\"} "));
    let rejected: usize = rejected.unwrap().parse().unwrap();
    assert!(rejected >= 6 * (CONNS - OPEN_FILES_LIMIT / 2), "{rejected}");
    let (code, log) = s.stop("-INT");
    assert_eq!(code, Some(0), "{log}");
    // The log messages are throttled.
    let messages = log.matches("closing the connection").count();
    assert!((1..50).contains(&messages), "{messages}: {log}");
}

/// The number of threads of all the processes of the current user, which `ulimit -u` limits.
#[cfg(unix)]
fn user_threads() -> usize {
    let field = |status: &str, name: &str| -> Option<usize> {
        status.lines().find_map(|l| l.strip_prefix(name))?.split_whitespace().next()?.parse().ok()
    };
    let uid = field(&std::fs::read_to_string("/proc/self/status").unwrap(), "Uid:");
    let statuses = std::fs::read_dir("/proc").unwrap().filter_map(|e| {
        // Processes may exit meanwhile.
        std::fs::read_to_string(e.ok()?.path().join("status")).ok()
    });
    statuses.filter(|s| field(s, "Uid:") == uid).filter_map(|s| field(&s, "Threads:")).sum()
}

#[cfg(unix)]
#[test]
fn many_connections_leave_threads_for_the_storage() {
    procutil::raise_open_files_limit().unwrap();
    // The threads of the other processes count too. The server may use a half of the limit for connections,
    // which leaves it about 500 more threads.
    let threads_limit = 2 * user_threads() + 1000;
    let max_conns = threads_limit / 2;
    let dir = tempfile::tempdir().unwrap();
    let mut command = Command::new("sh");
    // The option is `-p` in dash and `-u` in the other shells.
    let set_limit = format!("(ulimit -u 1) 2>/dev/null && ulimit -u {threads_limit} || ulimit -p {threads_limit}");
    command.args(["-c", &format!("{set_limit}; exec \"$0\" \"$@\"")]);
    command.arg(env!("CARGO_BIN_EXE_esmetrics"));
    let s = Server::spawn(command, dir.path());
    let conns: Vec<_> = (0..max_conns + 100).map(|_| TcpStream::connect(&s.addr).unwrap()).collect();
    thread::sleep(Duration::from_secs(1));
    let open = conns.iter().filter(|c| !is_closed(c)).count();
    assert!((100..=max_conns).contains(&open), "{open} connections are open; the limit is {max_conns}");
    drop(conns);
    thread::sleep(Duration::from_millis(500));
    let metrics = s.request("GET", "/metrics", "");
    assert!(metrics.contains("vm_rejected_conns_total{reason=\"cannot_start_thread\"} 0\n"), "{metrics}");
    let (code, log) = s.stop("-INT");
    assert_eq!(code, Some(0), "{log}");
}

/// The statuses and errors are the same as the ones of the Go binary, see also `tools/compare_payloads.py`.
#[test]
fn regexps_are_accepted_and_rejected_like_in_go() {
    let dir = tempfile::tempdir().unwrap();
    // Nobody reads the log meanwhile, so it must fit into the buffer of the pipe.
    let s = Server::start(dir.path(), &["-loggerMaxArgLen=100"]);
    s.request("POST", "/api/v1/import/prometheus", "foo{a=\"b\"} 1\nfoo{a=\"c\"} 2\n");
    s.request("POST", "/internal/force_flush", "");
    let nested = |depth: usize| "(".repeat(depth) + "b" + &")".repeat(depth);
    let nested_prefixes = (1..1100).map(|n| "a".repeat(n) + "b").collect::<Vec<_>>().join("|");
    let too_large = format!("(?:{}){{1000}}", "a".repeat(3400));
    let (too_deep, too_large_error) = ("expression nests too deeply", "expression too large");
    for (re, error) in [(nested(1001), too_deep), (nested_prefixes, too_deep), (too_large, too_large_error)] {
        // `/api/v1/query` and `/render` reject long queries earlier.
        let is_short = re.len() < 10_000;
        let expected = format!("error parsing regexp: {error}: `^(?:{re})$`");
        for op in ["=~", "!~"] {
            let filter = format!("foo{{a{op}\"{re}\"}}");
            let query = is_short.then(|| ("/api/v1/query", format!("query={filter}")));
            let series = ("/api/v1/series", format!("match[]={filter}"));
            let extra = ("/api/v1/series", format!("match[]=foo&extra_filters[]={{a{op}\"{re}\"}}"));
            let export = ("/api/v1/export", format!("match[]={filter}"));
            let deletion = ("/api/v1/admin/tsdb/delete_series", format!("match[]={filter}"));
            for (path, form) in query.into_iter().chain([series, extra, export, deletion]) {
                let response = s.post_form(path, &form);
                assert!(response.starts_with("HTTP/1.1 400"), "{path} {op}: {}", &response[..300.min(response.len())]);
                assert!(response.contains(&expected), "{path} {op}: {error}");
            }
        }
        let config = format!("- {{action: keep, source_labels: [a], regex: '{re}'}}");
        let relabeling = format!("metric={{a=\"b\"}}&relabel_configs={config}");
        assert!(s.post_form("/metric-relabel-debug", &relabeling).contains(&expected), "relabeling: {error}");
        if is_short {
            let response = s.post_form("/render", &format!("format=json&target=grep(foo,'{re}')"));
            let expected = format!("error parsing regexp: {error}: `{re}`");
            assert!(response.starts_with("HTTP/1.1 400") && response.contains(&expected), "graphite: {error}");
        }
    }
    let response = s.post_form("/api/v1/series", &format!("match[]=foo{{a=~\"{}\"}}", nested(990)));
    assert!(response.contains(r#""data":[{"__name__":"foo","a":"b"}]"#), "{response}");
}
