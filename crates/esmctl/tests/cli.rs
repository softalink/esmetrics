//! Compares the output of the binary with the one of Go, see `testdata/generate/cli_golden.py`.
#[cfg(unix)]
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use esm_testutil::process;
#[cfg(unix)]
use serde::Deserialize;

#[cfg(unix)]
/// Is shown after a wrong usage.
const COMMANDS: &str = "\n\nCOMMANDS:\n   help, h  Shows a list of commands or help for one command";

#[cfg(unix)]
#[derive(Deserialize)]
struct Golden {
    /// The help texts of the commands.
    texts: HashMap<String, String>,
    cases: Vec<Case>,
}

#[cfg(unix)]
#[derive(Deserialize)]
struct Case {
    args: Vec<String>,
    code: i32,
    out: String,
    err: String,
}

/// Replaces what differs between two runs, like `normalize` of the script.
fn normalize(s: &str) -> String {
    let mut out = String::new();
    let mut lines = s.split_inclusive('\n').peekable();
    while let Some(mut line) = lines.next() {
        if line.contains("\tbuild version") || line.contains("\tcommand-line flags") {
            continue;
        }
        // Builds may have a version.
        if line == "VERSION:\n" {
            lines.next_if(|l| l.starts_with("   "));
            lines.next_if_eq(&"\n");
            continue;
        }
        if line.starts_with("   --version, -v") {
            continue;
        }
        if line.starts_with("esmctl version ") {
            line = "esmctl version <version>\n";
        }
        let shape: String = line.chars().take(20).map(|c| if c.is_ascii_digit() { '0' } else { c }).collect();
        if shape == "0000/00/00 00:00:00 " {
            out += "<time> ";
            line = &line[20..];
        }
        let line = match (line.split_once("Total time: "), line.split_once("at TS ")) {
            (Some((before, _)), _) => format!("{before}Total time: <duration>\n"),
            (_, Some((before, _))) => format!("{before}at TS <now>\n"),
            _ => line.to_owned(),
        };
        // Go names the operation and the path in all the errors of files.
        let line = match line.split_once(": open /").and_then(|(before, rest)| Some((before, rest.split_once(": ")?.1)))
        {
            Some((before, error)) => format!("{before}: {error}"),
            None => line,
        };
        out += &line.replace("--help, -h     show", "--help, -h  show");
    }
    out
}

#[cfg(unix)]
/// The output of Go with the names of this repository. Links, state files and the protocol keep theirs.
fn renamed(s: &str) -> String {
    const NAMES: [(&str, &str); 7] = [
        ("VictoriaMetrics", "EsMetrics"),
        ("vmctl", "esmctl"),
        ("vminsert", "esinsert"),
        ("vmselect", "esselect"),
        ("EsMetrics Native", "VictoriaMetrics Native"),
        ("/victoriametrics/esmctl/", "/victoriametrics/vmctl/"),
        ("esmctl-vm-native-", "vmctl-vm-native-"),
    ];
    NAMES.iter().fold(s.to_owned(), |s, (from, to)| s.replace(from, to))
}

#[cfg(unix)]
/// Inserts the help texts.
fn expand(out: &str, texts: &HashMap<String, String>) -> String {
    texts.iter().fold(out.to_owned(), |out, (name, text)| {
        let with_commands = text.replacen(" [command options]", &format!(" [command options]{COMMANDS}"), 1);
        out.replace(&format!("{{{{{name}}}}}"), text).replace(&format!("{{{{{name}+commands}}}}"), &with_commands)
    })
}

fn esmctl(args: &[String], dir: &std::path::Path) -> (i32, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_esmctl"));
    command.args(args).current_dir(dir).stdin(Stdio::null());
    command.env_clear().envs([("PATH", "/usr/bin:/bin"), ("HOME", "/"), ("TMPDIR", "/tmp"), ("TZ", "UTC")]);
    // Sockets need it.
    #[cfg(windows)]
    command.env("SystemRoot", std::env::var_os("SystemRoot").unwrap());
    // SAFETY: `setsid` is async-signal-safe.
    #[cfg(unix)]
    unsafe {
        // The progress bars depend on the size of the controlling terminal.
        std::os::unix::process::CommandExt::pre_exec(&mut command, || {
            libc::setsid();
            Ok(())
        });
    }
    let output = command.output().unwrap();
    let text = |data: Vec<u8>| normalize(&String::from_utf8(data).unwrap());
    (output.status.code().unwrap(), text(output.stdout), text(output.stderr))
}

/// The expected output was written on Linux, and it has the error texts of the system.
#[cfg(unix)]
#[test]
fn output_is_the_one_of_go() {
    let golden: Golden = serde_json::from_str(include_str!("../testdata/cli/golden.json")).unwrap();
    assert_eq!(golden.cases.len(), include_str!("../testdata/cli/cases.txt").lines().count());
    let dir = tempfile::tempdir().unwrap();
    let mut failures = 0;
    for Case { args, code, out, err } in golden.cases {
        let want = (code, renamed(&expand(&out, &golden.texts)), renamed(&normalize(&err)));
        // Headers may be credentials, so they aren't shown.
        let want = (want.0, want.1, want.2.replace("in header \"foo\"", "in header number 1"));
        let got = esmctl(&args, dir.path());
        if got != want {
            failures += 1;
            eprintln!(
                "esmctl {args:?}\n--- got {}\n{}{}\n--- want {}\n{}{}",
                got.0, got.1, got.2, want.0, want.1, want.2
            );
        }
    }
    assert_eq!(failures, 0);
}

/// The errors are the ones of Go for these files.
#[test]
fn verify_block_reports_corrupted_blocks() {
    const EXPORT: &[u8] = include_bytes!("../testdata/native/export.bin");
    let dir = tempfile::tempdir().unwrap();
    let verify = |data: &[u8]| {
        std::fs::write(dir.path().join("export.bin"), data).unwrap();
        esmctl(&["verify-block".to_owned(), "export.bin".to_owned()], dir.path())
    };

    let (code, out, err) = verify(EXPORT);
    assert_eq!(code, 0, "{err}");
    assert!((out + &err).contains(r#"successfully verified block at path="export.bin", blockCount=68"#), "{err}");

    // The first metric name takes the bytes 20..53, and the first block the bytes 57..273.
    let block_error = "cannot unmarshal native block from 216 bytes: ";
    for (offset, value, want) in [
        (52, 5, "cannot unmarshal metricName from 33 bytes: cannot unmarshal tag: cannot unmarshal value: "),
        (57, 97, &format!("{block_error}invalid blockHeader: MaxTimestamp cannot be smaller than MinTimestamp; got ")),
        (73, 134, &format!("{block_error}invalid blockHeader: unsupported TimestampsMarshalType: ")),
        (272, 130, &format!("{block_error}invalid data: cannot unmarshal 62 values from len(src)=131 bytes: ")),
    ] {
        let mut data = EXPORT.to_vec();
        data[offset] = value;
        let (code, out, err) = verify(&data);
        assert_eq!(code, 1, "offset {offset}: {out}");
        let want = format!(
            r#"cannot parse block at path="export.bin", blocksCount=67: error when processing native block: {want}"#
        );
        assert!(err.contains(&want), "offset {offset}: {err}");
    }
}

/// Unlike the other tests, this one looks at the unchanged output, as Go shows some of these secrets.
#[test]
fn credentials_are_not_shown() {
    let block = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/tsdb/block");
    let time = "2024-01-30T00:00:00Z";
    let prometheus = format!("prometheus --prom-snapshot={block} --vm-backoff-retries=1");
    let read = format!(
        "remote-read --remote-read-filter-time-start={time} --remote-read-filter-time-end={time} \
         --remote-read-step-interval=day"
    );
    let influx = "influx --influx-database=db";
    let opentsdb = "opentsdb --otsdb-filters=a --otsdb-retentions=sum-1m-avg:1h:4h";
    let native = format!("vm-native --vm-native-filter-time-start={time} --vm-native-backoff-retries=1");
    let mut cases = Vec::new();
    // A refused connection, an invalid port, a missing scheme and an invalid URL.
    for addr in ["http://u:CANARY@127.0.0.1:1", "http://u:CANARY@h:99999999", "u:CANARY@h", "http://u:CANARY@h/%zz"] {
        cases.extend([
            format!("{prometheus} --vm-addr={addr}"),
            format!("{influx} --influx-addr={addr}"),
            format!("{opentsdb} --otsdb-addr={addr}"),
            format!("{read} --remote-read-src-addr={addr}"),
            format!("{native} --vm-native-src-addr={addr} --vm-native-dst-addr={addr}"),
            format!("{native} --vm-native-src-addr={addr} --vm-native-dst-addr={addr} --vm-intercluster"),
        ]);
    }
    cases.extend([
        format!("{prometheus} --vm-addr=http://127.0.0.1:1 --vm-user=u --vm-password=CANARY"),
        format!("{prometheus} --vm-addr=http://127.0.0.1:1 --vm-bearer-token=CANARY"),
        format!("{prometheus} --vm-headers=CANARY"),
        format!("{read} --remote-read-src-addr=http://127.0.0.1:1 --remote-read-headers=CANARY"),
        format!("{native} --vm-native-src-addr=http://127.0.0.1:1 --vm-native-dst-addr=http://127.0.0.1:1 --vm-native-src-headers=CANARY"),
    ]);
    for case in cases {
        let dir = tempfile::tempdir().unwrap();
        let args: Vec<String> = case.split_whitespace().map(str::to_owned).collect();
        let output = Command::new(env!("CARGO_BIN_EXE_esmctl"))
            .args(args)
            .args(["--disable-progress-bar", "--verbose"])
            .current_dir(dir.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let mut shown = [output.stdout, output.stderr].concat();
        assert_eq!(output.status.code(), Some(1), "{case}: {}", String::from_utf8_lossy(&shown));
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let entry = entry.unwrap();
            shown.extend(entry.file_name().as_encoded_bytes());
            shown.extend(std::fs::read(entry.path()).unwrap_or_default());
        }
        let shown = String::from_utf8_lossy(&shown);
        assert!(!shown.contains("CANARY"), "{case}: {shown}");
    }
}

/// Answers requests until the test binary exits. `respond` gets the head and returns the status, the headers and the body.
fn serve(respond: impl Fn(&str) -> (u16, &'static str, String) + Send + Sync + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let respond = Arc::new(respond);
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let (mut conn, respond) = (BufReader::new(conn.unwrap()), Arc::clone(&respond));
            std::thread::spawn(move || {
                loop {
                    let mut head = String::new();
                    while !head.ends_with("\r\n\r\n") {
                        if !matches!(conn.read_line(&mut head), Ok(n) if n > 0) {
                            return;
                        }
                    }
                    let len = head
                        .to_lowercase()
                        .split_once("content-length: ")
                        .map_or(0, |(_, rest)| rest.lines().next().unwrap().parse().unwrap());
                    std::io::copy(&mut (&mut conn).take(len), &mut std::io::sink()).unwrap();
                    let (status, headers, body) = respond(&head);
                    let len = if status == 204 { String::new() } else { format!("Content-Length: {}\r\n", body.len()) };
                    let response = format!("HTTP/1.1 {status} X\r\n{len}{headers}\r\n{body}");
                    if conn.get_mut().write_all(response.as_bytes()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    addr
}

/// Servers may also echo requests in the fields of valid responses.
#[test]
fn credentials_echoed_in_json_are_not_shown() {
    for field in ["", "error", "data", "results", "series", "result error"] {
        let addr = serve(move |head| {
            if head.starts_with("GET /health") {
                return (200, "", String::new());
            }
            if head.starts_with("GET /ping") {
                return (204, "", String::new());
            }
            let echo = serde_json::to_string(head).unwrap();
            let body = match field {
                "" => echo,
                "series" => format!(
                    r#"{{"results":[{{"series":[{{"columns":["fieldType","fieldKey"],"values":[[[{echo}],1]]}}]}}]}}"#
                ),
                "result error" => format!(r#"{{"results":[{{"error":{echo}}}]}}"#),
                _ => format!(r#"{{"{field}":{echo}}}"#),
            };
            (200, "Content-Type: application/json\r\n", body)
        });
        let url = format!("http://{addr}");
        let with_password = format!("http://u:CANARY@{addr}");
        for case in [
            format!(
                "influx --influx-database=db --vm-addr={url} --influx-addr={url} --influx-user=u --influx-password=CANARY"
            ),
            format!("influx --influx-database=db --vm-addr={url} --influx-addr={with_password}"),
            format!(
                "opentsdb --otsdb-filters=a --otsdb-retentions=sum-1m-avg:1h:4h --vm-addr={url} --otsdb-addr={with_password}"
            ),
            format!(
                "vm-native --vm-native-filter-time-start=2024-01-30T00:00:00Z --vm-native-src-bearer-token=CANARY --vm-native-src-addr={url} --vm-native-dst-addr={url}"
            ),
            format!(
                "vm-native --vm-native-filter-time-start=2024-01-30T00:00:00Z --vm-intercluster --vm-native-src-user=u --vm-native-src-password=CANARY --vm-native-src-addr={url} --vm-native-dst-addr={url}"
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let args: Vec<String> = case.split_whitespace().map(str::to_owned).collect();
            let (_, out, err) = esmctl(&args, dir.path());
            let shown = out + &err;
            // The latter is the one of basic auth.
            assert!(!shown.contains("CANARY") && !shown.contains("dTpDQU5BUl"), "{field:?} {case}: {shown}");
        }
    }
}

/// Runs an import and interrupts it `signals` times during the request with the given path.
fn interrupt(path: &'static str, signals: usize) -> (i32, String, usize) {
    let (started_tx, started) = channel();
    let (release, released) = channel::<()>();
    let (started_tx, released) = (Mutex::new(started_tx), Mutex::new(released));
    let imports = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&imports);
    let addr = serve(move |head| {
        if head.contains(path) {
            let _ = started_tx.lock().unwrap().send(());
            // It is disconnected once every request may finish.
            let _ = released.lock().unwrap().recv();
        }
        if head.starts_with("POST") {
            counter.fetch_add(1, Ordering::SeqCst);
            return (204, "", String::new());
        }
        (200, "", String::new())
    });
    let block = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/tsdb/block");
    let dir = tempfile::tempdir().unwrap();
    let mut child = process::interruptible(&mut Command::new(env!("CARGO_BIN_EXE_esmctl")))
        .args([
            "prometheus",
            "--disable-progress-bar",
            &format!("--prom-snapshot={block}"),
            &format!("--vm-addr=http://{addr}"),
        ])
        .arg(format!("--prom-tmp-dir-path={}", dir.path().display()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    started.recv_timeout(Duration::from_secs(60)).unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    for i in 0..signals {
        process::interrupt(&child);
        let mut line = String::new();
        while i == 0 && !line.contains("- Execution cancelled") {
            line.clear();
            assert!(stdout.read_line(&mut line).unwrap() > 0);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(release);
    let output = child.wait_with_output().unwrap();
    let err = String::from_utf8(output.stderr).unwrap();
    (output.status.code().unwrap_or(-1), err, imports.load(Ordering::SeqCst))
}

#[test]
fn interrupts_are_handled_like_in_go() {
    // The batches are still delivered, even if the user is impatient.
    for signals in [1, 2] {
        let (code, err, imports) = interrupt("/api/v1/import", signals);
        assert_eq!(code, 0, "{err}");
        assert!(imports > 0 && err.contains("Import finished!"), "{err}");
    }
    // Nothing is imported if the importer didn't exist yet.
    let (code, err, imports) = interrupt("/health", 1);
    assert_eq!((code, imports), (1, 0), "{err}");
    let want = "cannot read block \"01MAWJFYP4W1WEYEN55EVBERRN\": block: 01MAWJFYP4W1WEYEN55EVBERRN: get postings offset \
                entry: context canceled";
    assert!(err.contains(want), "{err}");
}
