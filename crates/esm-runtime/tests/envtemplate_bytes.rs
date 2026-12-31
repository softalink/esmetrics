//! Environment variables which aren't valid UTF-8 are substituted byte for byte, as in Go.
//! The variables are read once per process, so the test runs itself again with them set.
#![cfg(unix)]
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::process::Command;

#[test]
fn keeps_invalid_utf8() {
    if std::env::var_os("ENVTEMPLATE_CHILD").is_some() {
        let got = esm_runtime::envtemplate::replace_bytes(b"\xfe%{ENVTEMPLATE_RAW}|%{ENVTEMPLATE_REF}");
        assert_eq!(got, b"\xfe\xffraw|<\xffraw>");
        return;
    }
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "keeps_invalid_utf8"])
        .env("ENVTEMPLATE_CHILD", "1")
        .env("ENVTEMPLATE_RAW", OsStr::from_bytes(b"\xffraw"))
        .env("ENVTEMPLATE_REF", "<%{ENVTEMPLATE_RAW}>")
        .status()
        .unwrap();
    assert!(status.success());
}
