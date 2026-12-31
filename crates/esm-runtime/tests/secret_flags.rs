//! Secrets in flag values and arguments must not reach logs, error texts, `/flags` or `/metrics`.
//! Go shows most of them.
use std::process::Command;

use esm_runtime::envflag::parse_flags;
use esm_runtime::flag;
use esm_runtime::flagutil::{ArrayString, write_flags};

flag!(CONFIG: String, "my.config", String::new(), "a url");
flag!(URLS: ArrayString, "my.urls", ArrayString::default(), "urls");
flag!(SWITCH: bool, "my.abool", false, "a switch");
flag!(PASSWORD: String, "my.password", String::new(), "a secret");
flag!(HIDDEN: String, "my.hidden", String::new(), "secret by -secret.flags");
flag!(COUNT: i64, "my.keyCount", 0, "a number with a secret name");

fn assert_clean(text: &str) {
    assert!(!text.contains("hunter2"), "secret leaked: {text}");
}

fn parse_error(args: &[&str]) -> String {
    parse_flags(args.iter().map(|a| (*a).to_owned())).unwrap_err()
}

/// Runs the test `name` again in a child process and returns its output.
fn run_child(name: &str, env: &[(&str, &str)]) -> String {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env("SECRET_FLAGS_CHILD", "1")
        .envs(env.iter().copied())
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap() + &String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{text}");
    text
}

fn is_child() -> bool {
    std::env::var_os("SECRET_FLAGS_CHILD").is_some()
}

#[test]
fn flag_values_are_masked_in_the_log_flags_page_and_metrics() {
    if is_child() {
        let args = [
            "-my.config=http://u:hunter2@h/x?authKey=hunter2",
            "-my.urls=http://h1/?x=1,http://h2/?authKey=hunter2",
            "-my.urls=http://h3/?a=1#f,http://h4/?access_key=hunter2",
        ];
        parse_flags(args.map(str::to_owned)).unwrap();
        esm_runtime::logger::init();
        let mut out = String::new();
        write_flags(&mut out);
        esm_runtime::appmetrics::write_prometheus_metrics(&mut out);
        println!("{out}");
        return;
    }
    let text = run_child("flag_values_are_masked_in_the_log_flags_page_and_metrics", &[]);
    assert_clean(&text);
    for kept in ["-my.config=\"http://xxxxx@h/x?authKey=secret\"", "name=\"my.urls\"", "http://h2/?authKey=secret"] {
        assert!(text.contains(kept), "{kept} missing in {text}");
    }
}

#[test]
fn leftover_arguments_are_masked() {
    let cases: [&[&str]; 7] = [
        &["-my.abool", "true", "-my.password=hunter2", "-my.config=x"],
        &["-my.abool", "true", "-my.password", "hunter2"],
        &["-my.abool", "true", "-secret.flags=my.hidden", "-my.hidden=hunter2"],
        &["-secret.flags", "my.hidden", "-my.abool", "true", "-my.hidden", "hunter2"],
        &["-my.abool", "true", "-pushmetrics.header=Authorization: hunter2"],
        &["-my.abool", "true", "-my.config=http://u:hunter2@h/?authKey=hunter2"],
        // A space after `=` or in an unquoted value leaves the secret as a positional argument.
        &["-my.password=", "hunter2"],
    ];
    for args in cases {
        let err = parse_error(args);
        assert_clean(&err);
        assert!(err.starts_with("unprocessed command-line args left: ["), "{err}");
    }
    let err = parse_error(&["-my.abool", "true", "-my.config=x"]);
    assert!(err.contains("[true -my.config=x]"), "{err}");
}

#[test]
fn invalid_values_of_secret_flags_are_masked() {
    assert_clean(&parse_error(&["-my.keyCount=hunter2"]));
}

#[test]
fn invalid_env_values_of_secret_flags_are_masked() {
    if is_child() {
        println!("{}", parse_error(&["-envflag.enable"]));
        return;
    }
    let text = run_child("invalid_env_values_of_secret_flags_are_masked", &[("my_keyCount", "hunter2")]);
    assert_clean(&text);
    assert!(text.contains("cannot set flag my.keyCount"), "{text}");
}

#[test]
fn oauth2_endpoint_params_are_secret() {
    for name in
        ["remoteWrite.oauth2.endpointParams", "datasource.oauth2.endpointParams", "notifier.oauth2.endpointParams"]
    {
        assert_eq!(esm_runtime::flagutil::shown_flag_value(name, r#"{"password":"hunter2"}"#), "secret");
    }
}
