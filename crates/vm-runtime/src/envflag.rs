//! `lib/envflag`: flags from the command line and, optionally, from environment variables.
use std::io::Write;

use crate::flagutil::{self, ArrayString, FlagValue};
use crate::{envtemplate, flag};

flag!(
    ENABLE: bool,
    "envflag.enable",
    false,
    "Whether to enable reading flags from environment variables in addition to the command line. Command line flag \
     values have priority over values from environment vars. Flags are read only from the command line if this flag \
     isn't set. See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#environment-variables \
     for more details"
);
flag!(PREFIX: String, "envflag.prefix", String::new(), "Prefix for environment variables if -envflag.enable is set");
flag!(
    SECRET_FLAGS: ArrayString,
    "secret.flags",
    ArrayString::default(),
    "Comma-separated list of flag names with secret values. Values for these flags are hidden in logs and on /metrics page"
);

/// Why the flags can't be used.
enum ParseError {
    /// Go's `flag` package reports it on the usage output, followed by the usage.
    Flag(String),
    /// Go's `lib/envflag` reports it with `log.Fatalf`.
    Fatal(String),
}

/// Parses environment variables and command-line flags. Command-line flags win.
///
/// Must be called before any flag is read. Exits on invalid flags and on `-help`, after writing
/// `usage` and the help to stdout, since it is easier to grep or pipe.
pub fn parse(usage: &str) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The logger isn't initialized yet.
    match try_parse(args) {
        Ok(()) => apply_secret_flags(SECRET_FLAGS.get()),
        Err(ParseError::Flag(err)) => {
            let is_help = err == flagutil::HELP_REQUESTED;
            if !is_help {
                print_stdout(&format!("{err}\n"));
            }
            print_stdout(&flagutil::usage(usage));
            std::process::exit(if is_help { 0 } else { 2 });
        }
        Err(ParseError::Fatal(err)) => {
            let now = crate::logger::format_utc_millis(crate::clock::now_nanos() / 1_000_000);
            eprintln!("{} {err}", now[..19].replace('-', "/").replace('T', " "));
            std::process::exit(1);
        }
    }
}

/// Unlike `print!`, it doesn't panic if the reader of a pipe is gone.
fn print_stdout(s: &str) {
    let _ = std::io::stdout().write_all(s.as_bytes());
}

/// `ParseFlagSet`: parses `args`, then fills the flags absent there from the environment.
pub fn parse_flags(args: impl IntoIterator<Item = String>) -> Result<(), String> {
    try_parse(args).map_err(|(ParseError::Flag(err) | ParseError::Fatal(err))| err)
}

fn try_parse(args: impl IntoIterator<Item = String>) -> Result<(), ParseError> {
    let args = expand_args(args);
    // Before anything can fail, so that error messages hide the flags listed there.
    register_listed_secret_flags(&args);
    let rest = flagutil::parse_args(args.clone()).map_err(ParseError::Flag)?;
    if !rest.is_empty() {
        let shown = flagutil::redact_args(&args);
        let rest = shown[shown.len() - rest.len()..].join(" ");
        return Err(ParseError::Fatal(format!(
            "unprocessed command-line args left: [{rest}]; the most likely reason is missing `=` between boolean flag \
             name and value; see https://pkg.go.dev/flag#hdr-Command_line_flag_syntax"
        )));
    }
    if !*ENABLE.get() {
        return Ok(());
    }
    let prefix = PREFIX.get();
    if let Some(list) = envtemplate::lookup_env(&env_flag_name(prefix, SECRET_FLAGS.name)) {
        register_secret_flag_list(list);
    }
    for (name, flag) in flagutil::all_flags() {
        // The two envflag flags are read above, so they can't be set from the environment any more.
        if flag.is_set() || name == ENABLE.name || name == PREFIX.name {
            continue;
        }
        let var = env_flag_name(prefix, name);
        if let Some(v) = envtemplate::lookup_env(&var) {
            flag.set(v).map_err(|e| {
                let shown = flagutil::shown_flag_value(name, v);
                let reason = if shown == v { format!(": {e}") } else { String::new() };
                ParseError::Fatal(format!(
                    "cannot set flag {name} to {shown:?}, which is read from env var {var:?}{reason}"
                ))
            })?;
        }
    }
    Ok(())
}

/// Substitutes `%{ENV_VAR}` placeholders in the args, dropping the args which become empty.
fn expand_args(args: impl IntoIterator<Item = String>) -> Vec<String> {
    args.into_iter().map(|a| envtemplate::replace_string(&a)).filter(|a| !a.is_empty()).collect()
}

fn env_flag_name(prefix: &str, name: &str) -> String {
    // Env var names cannot contain dots.
    format!("{prefix}{}", name.replace('.', "_"))
}

/// Registers the flags listed by `-secret.flags` in `args`, which may not be parsable.
fn register_listed_secret_flags(args: &[String]) {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let Some(body) = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')) else { continue };
        let value = match body.split_once('=') {
            Some((name, value)) => (name == SECRET_FLAGS.name).then_some(value),
            None if body == SECRET_FLAGS.name => args.next().map(String::as_str),
            None => None,
        };
        if let Some(list) = value {
            register_secret_flag_list(list);
        }
    }
}

fn register_secret_flag_list(list: &str) {
    // An invalid list is reported when the flag is set.
    if let Ok(list) = ArrayString::parse(list) {
        apply_secret_flags(&list);
    }
}

/// Registers the flags listed in `-secret.flags`.
fn apply_secret_flags(list: &ArrayString) {
    for name in list.iter() {
        flagutil::register_secret_flag(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flagutil::{is_secret_flag, unregister_all_secret_flags};

    #[test]
    fn apply_secret_flags() {
        let list = ArrayString::parse("foo,bar").unwrap();
        assert!(!is_secret_flag("foo") && !is_secret_flag("bar"));
        super::apply_secret_flags(&list);
        assert!(is_secret_flag("foo") && is_secret_flag("bar"));
        unregister_all_secret_flags();
    }

    #[test]
    fn maps_flag_names_to_env_vars() {
        assert_eq!(env_flag_name("VM_", "memory.allowedPercent"), "VM_memory_allowedPercent");
    }
}
