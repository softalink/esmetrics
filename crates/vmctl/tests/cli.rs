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
    let mut failures = 0;
    for Case { args, code, out, err } in golden.cases {
        let want = (code, expand(&out, &golden.texts), err);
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
