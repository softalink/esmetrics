//! Runs the binary, since the flags, which it sets for every run, can't change within a process.
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Output};

use regex::Regex;
use serde_json::Value;

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_esmalert-tool"))
        .args(args)
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/unittest/testdata"))
        .output()
        .unwrap()
}

/// The tests of Go, in a module with the name of their package.
mod unittest {
    use super::run;

    #[test]
    fn unit_test_failure() {
        let f = |file: &str| {
            let output = run(&["unittest", &format!("--files=./{file}")]);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(1), "{file}: {stderr}");
            assert!(stderr.trim_end().ends_with("unittest failed"), "{file}: {stderr}");
        };

        f("failed-test-with-missing-rulefile.yaml");

        f("failed-test.yaml");

        // start_timestamp on 1970-01-01
        f("failed-start-timestamp.yaml");

        // start_timestamp with unsupported format
        f("failed-start-timestamp-format.yaml");
    }

    #[test]
    fn unit_test_success() {
        let f = |args: &[&str]| {
            let output = run(&[&["unittest"], args].concat());
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "{args:?}: {stdout}\n{}", String::from_utf8_lossy(&output.stderr));
        };
        let labels = ["--external.label=cluster=prod", "--external.url=http://grafana:3000"];

        // run multi files with random http port
        f(&["--files=./test1.yaml", "--files=./test2.yaml", labels[0], labels[1]]);

        // every rule group is evaluated on its own interval
        f(&["--files=./group-interval-test.yaml", "--respectGroupInterval"]);

        // every rule group is evaluated on its own interval from start_timestamp
        f(&["--files=./start-timestamp-group-interval.yaml", "--respectGroupInterval"]);

        // every rule group is evaluated on the evaluation_interval
        f(&["--files=./group-interval-default-test.yaml"]);

        // disable group label
        // template with null external values
        // specify httpListenAddr
        f(&["--files=./disable-group-label.yaml", "--disableAlertgroupLabel", "--httpListenPort=8880"]);

        // custom start_timestamp
        f(&["--files=./start-timestamp.yaml", labels[0], labels[1]]);
    }
}

/// The output of the official binary with the names of this repository. Links keep theirs.
fn renamed(s: &str) -> String {
    s.replace("vmalert-tool", "esmalert-tool")
        .replace("VMAlert", "EsmAlert")
        .replace("/victoriametrics/esmalert-tool/", "/victoriametrics/vmalert-tool/")
}

/// Compares the output with that of the official binary, where versions, times and places in the source are replaced.
#[test]
fn output_is_that_of_the_official_binary() {
    let replacements = [
        (r"esmalert-tool-esmetrics-\S+", "VERSION"),
        (r"\d{4}/\d\d/\d\d \d\d:\d\d:\d\d", "DATE"),
        (r"Total time: \S+", "Total time: D"),
        (r"\d{4}-\d\d-\d\dT[\d:.]+Z\t(\w+)\t\S+:\d+", "TS\t$1\tFILE"),
    ];
    let replacements = replacements.map(|(re, with)| (Regex::new(re).unwrap(), with));
    let normalize = |b: &[u8]| {
        let s = String::from_utf8_lossy(b).into_owned();
        replacements.iter().fold(s, |s, (re, with)| re.replace_all(&s, *with).into_owned())
    };
    for line in include_str!("testdata/cli.jsonl").lines() {
        let case: Value = serde_json::from_str(line).unwrap();
        let args: Vec<&str> = case["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
        let output = run(&args);
        assert_eq!(normalize(&output.stdout), renamed(case["stdout"].as_str().unwrap()), "stdout of {args:?}");
        assert_eq!(normalize(&output.stderr), renamed(case["stderr"].as_str().unwrap()), "stderr of {args:?}");
        assert_eq!(output.status.code().map(i64::from), case["rc"].as_i64(), "exit code of {args:?}");
    }
}

/// The files may be URLs.
#[test]
fn output_hides_credentials_of_urls() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://user:PASS1@{}/x.yaml?token=PASS2", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            let n = conn.read(&mut [0; 4096]).unwrap();
            assert!(n > 0);
            let body = "rule_files: ['http://user:PASS3@127.0.0.1:1/r?token=PASS4']\n";
            write!(conn, "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len())
                .unwrap();
        }
    });
    let output = run(&["unittest", &format!("--files={url}")]);
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(text.contains("Unit Testing:  http://xxxxx@127.0.0.1:"), "{text}");
    assert!(text.contains("failed to parse `rule_files`") && !text.contains("PASS"), "{text}");
}
