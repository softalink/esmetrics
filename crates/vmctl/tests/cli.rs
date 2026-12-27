//! Compares the output of the binary with the one of Go, see `testdata/generate/cli_golden.py`.
use std::collections::HashMap;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use serde::Deserialize;

/// Is shown after a wrong usage.
const COMMANDS: &str = "\n\nCOMMANDS:\n   help, h  Shows a list of commands or help for one command";

#[derive(Deserialize)]
struct Golden {
    /// The help texts of the commands.
    texts: HashMap<String, String>,
    cases: Vec<Case>,
}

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
        if line.starts_with("vmctl version ") {
            line = "vmctl version <version>\n";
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

/// Inserts the help texts.
fn expand(out: &str, texts: &HashMap<String, String>) -> String {
    texts.iter().fold(out.to_owned(), |out, (name, text)| {
        let with_commands = text.replacen(" [command options]", &format!(" [command options]{COMMANDS}"), 1);
        out.replace(&format!("{{{{{name}}}}}"), text).replace(&format!("{{{{{name}+commands}}}}"), &with_commands)
    })
}

fn vmctl(args: &[String], dir: &std::path::Path) -> (i32, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_vmctl"));
    command.args(args).current_dir(dir).stdin(Stdio::null());
    command.env_clear().envs([("PATH", "/usr/bin:/bin"), ("HOME", "/"), ("TMPDIR", "/tmp"), ("TZ", "UTC")]);
    // SAFETY: `setsid` is async-signal-safe.
    unsafe {
        // The progress bars depend on the size of the controlling terminal.
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let output = command.output().unwrap();
    let text = |data: Vec<u8>| normalize(&String::from_utf8(data).unwrap());
    (output.status.code().unwrap(), text(output.stdout), text(output.stderr))
}

#[test]
fn output_is_the_one_of_go() {
    let golden: Golden = serde_json::from_str(include_str!("../testdata/cli/golden.json")).unwrap();
    assert_eq!(golden.cases.len(), include_str!("../testdata/cli/cases.txt").lines().count());
    let dir = tempfile::tempdir().unwrap();
    // Only builds with a version have the flag for showing it. Set VM_BUILD_VERSION for running these cases, too.
    let has_version = option_env!("VM_BUILD_VERSION").is_some_and(|v| !v.is_empty());
    let mut failures = 0;
    for Case { args, code, out, err } in golden.cases {
        if !has_version && args.iter().any(|a| a.starts_with("-v") || a == "--version") {
            continue;
        }
        let want = (code, expand(&out, &golden.texts), normalize(&err));
        // Headers may be credentials, so they aren't shown.
        let want = (want.0, want.1, want.2.replace("in header \"foo\"", "in header number 1"));
        let got = vmctl(&args, dir.path());
        if got != want {
            failures += 1;
            eprintln!(
                "vmctl {args:?}\n--- got {}\n{}{}\n--- want {}\n{}{}",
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
        vmctl(&["verify-block".to_owned(), "export.bin".to_owned()], dir.path())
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
