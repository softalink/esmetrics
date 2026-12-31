//! The flags logged at startup are shortened before quoting, as Go's `%q` arguments are.
//! `logger::init` writes to stderr, so the test runs itself again and reads it.
use std::process::Command;

#[test]
fn shortens_flag_values_inside_the_quotes() {
    if std::env::var_os("LOGGER_FLAGS_CHILD").is_some() {
        let args = ["-loggerMaxArgLen=10", "-loggerJSONFields=msg:0123456789abcdef"];
        esm_runtime::envflag::parse_flags(args.map(str::to_owned)).unwrap();
        esm_runtime::logger::init();
        return;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "shortens_flag_values_inside_the_quotes", "--nocapture"])
        .env("LOGGER_FLAGS_CHILD", "1")
        .output()
        .unwrap();
    assert!(output.status.success());
    let log = String::from_utf8(output.stderr).unwrap();
    assert!(log.contains("\t  -logg..elds=\"msg:..cdef\"\n"), "{log}");
}
