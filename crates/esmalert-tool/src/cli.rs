//! The command line, as `github.com/urfave/cli` handles it.
use std::collections::VecDeque;

use esm_runtime::buildinfo;
use esm_runtime::gofmt::Quoted;

use crate::unittest::{self, Options};

pub enum Error {
    Failed(String),
    /// An unknown command.
    NoHelpTopic(String),
}

const SUBCOMMAND_HELP: &str = "NAME:
   esmalert-tool unittest - Run unittest for alerting and recording rules.

USAGE:
   More info in https://docs.victoriametrics.com/victoriametrics/vmalert-tool/#unit-testing-for-rules
";

const SUBCOMMANDS: &str = "
COMMANDS:
   help, h  Shows a list of commands or help for one command
";

const SUBCOMMAND_OPTIONS: &str = r#"
OPTIONS:
   --files value [ --files value ]  File path or http url with test files. Supports an array of values separated by comma or specified via multiple flags.
                                              Supports hierarchical patterns and regexpes.
      Examples:
       -files="/path/to/file". Path to a single test file.
       -files="http://<some-server-addr>/path/to/test.yaml". HTTP URL to a test file.
       -files="dir/**/*.yaml". Includes all the .yaml files in "dir" subfolders recursively.
   --disableAlertgroupLabel                           disable adding group's Name as label to generated alerts and time series. (default: false)
   --respectGroupInterval                             Whether to evaluate every rule group on its own interval instead of the file-wide evaluation_interval. Groups without interval keep using evaluation_interval. Disabled by default for backward compatibility. (default: false)
   --external.label value [ --external.label value ]  Optional label in the form 'name=value' to add to all generated recording rules and alerts. Supports an array of values separated by comma or specified via multiple flags.
   --external.url value                               Optional external URL to template in rule's labels or annotations.
   --httpListenPort value                             Optional local port for incoming HTTP requests. If not specified, a random unoccupied port will be used.
   --loggerLevel value                                Minimum level of errors to log. Possible values: INFO, WARN, ERROR, FATAL, PANIC (default "ERROR").
   --help, -h                                         show help
"#;

const HELP_OF_HELP: &str = "NAME:
   esmalert-tool unittest help - Shows a list of commands or help for one command

USAGE:
   esmalert-tool unittest help [command options] [command]

OPTIONS:
   --help, -h  show help
";

fn print_app_help() {
    println!(
        "NAME:
   esmalert-tool - EsmAlert command-line tool

USAGE:
   More info in https://docs.victoriametrics.com/victoriametrics/vmalert-tool/

VERSION:
   {}

COMMANDS:
   unittest  Run unittest for alerting and recording rules.
   help, h   Shows a list of commands or help for one command

GLOBAL OPTIONS:
   --help, -h     show help
   --version, -v  print the version",
        buildinfo::version()
    );
}

fn print_unittest_help() {
    print!("{SUBCOMMAND_HELP}{SUBCOMMAND_OPTIONS}");
}

/// The next flag with its value, or `None` if a positional argument comes next. The semantics are those of Go's
/// package `flag`.
fn next_flag(args: &mut VecDeque<String>) -> Option<(String, Option<String>)> {
    let arg = args.front()?;
    if arg == "--" {
        args.pop_front();
        return None;
    }
    let body = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')).filter(|body| !body.is_empty())?;
    let (name, value) = body.split_once('=').map_or((body, None), |(n, v)| (n, Some(v.to_owned())));
    let flag = (name.to_owned(), value);
    args.pop_front();
    Some(flag)
}

/// `strconv.ParseBool` for the value of a flag, which may be omitted.
fn parse_bool(name: &str, value: Option<&str>) -> Result<bool, String> {
    match value {
        None | Some("1" | "t" | "T" | "TRUE" | "true" | "True") => Ok(true),
        Some("0" | "f" | "F" | "FALSE" | "false" | "False") => Ok(false),
        Some(v) => Err(format!("invalid boolean value {} for -{name}: parse error", Quoted(v))),
    }
}

fn undefined(name: &str) -> String {
    format!("flag provided but not defined: -{name}")
}

/// Runs the command. `args` don't include the name of the program.
pub fn run(args: &[String]) -> Result<(), Error> {
    let mut args: VecDeque<String> = args.iter().cloned().collect();
    let (mut help, mut version) = (false, false);
    while let Some((name, value)) = next_flag(&mut args) {
        let result = match name.as_str() {
            "help" | "h" => parse_bool(&name, value.as_deref()).map(|v| help = v),
            "version" | "v" => parse_bool(&name, value.as_deref()).map(|v| version = v),
            _ => Err(undefined(&name)),
        };
        if let Err(e) = result {
            println!("Incorrect Usage: {e}\n");
            print_app_help();
            return Err(Error::Failed(e));
        }
    }
    let command = args.pop_front();
    if help {
        return show_help(command.as_deref());
    }
    if version {
        println!("esmalert-tool version {}", buildinfo::version());
        return Ok(());
    }
    match command.as_deref() {
        Some("unittest") => run_unittest(args),
        Some("help" | "h") => show_help(args.front().map(String::as_str)),
        command => show_help(command),
    }
}

fn show_help(topic: Option<&str>) -> Result<(), Error> {
    match topic {
        None => print_app_help(),
        Some("unittest") => print_unittest_help(),
        Some("help" | "h") => print!("{}", HELP_OF_HELP.replace("esmalert-tool unittest help", " help")),
        Some(topic) => return Err(Error::NoHelpTopic(topic.to_owned())),
    }
    Ok(())
}

/// Appends the values of a list flag.
fn add_values(list: &mut Vec<String>, value: &str) {
    list.extend(value.split(',').map(|v| v.trim().to_owned()));
}

fn run_unittest(mut args: VecDeque<String>) -> Result<(), Error> {
    let mut options = Options::default();
    let mut files = None;
    let mut help = false;
    let mut parse = |args: &mut VecDeque<String>| -> Result<(), String> {
        while let Some((name, value)) = next_flag(args) {
            match name.as_str() {
                "help" | "h" => help = parse_bool(&name, value.as_deref())?,
                "disableAlertgroupLabel" => {
                    options.disable_alertgroup_label = parse_bool(&name, value.as_deref())?;
                }
                "respectGroupInterval" => options.respect_group_interval = parse_bool(&name, value.as_deref())?,
                "files" | "external.label" | "external.url" | "httpListenPort" | "loggerLevel" => {
                    let value = value.or_else(|| args.pop_front());
                    let value = value.ok_or_else(|| format!("flag needs an argument: -{name}"))?;
                    match name.as_str() {
                        "files" => add_values(files.get_or_insert_default(), &value),
                        "external.label" => add_values(&mut options.external_labels, &value),
                        "external.url" => options.external_url = value,
                        "httpListenPort" => options.http_listen_port = value,
                        _ => options.logger_level = value,
                    }
                }
                _ => return Err(undefined(&name)),
            }
        }
        Ok(())
    };
    if let Err(e) = parse(&mut args) {
        println!("Incorrect Usage: {e}\n");
        print!("{SUBCOMMAND_HELP}{SUBCOMMANDS}{SUBCOMMAND_OPTIONS}");
        return Err(Error::Failed(e));
    }
    if help {
        print_unittest_help();
        return Ok(());
    }
    let Some(files) = files else {
        if matches!(args.front().map(String::as_str), Some("help" | "h")) {
            print!("{HELP_OF_HELP}");
        } else {
            print_unittest_help();
        }
        return Err(Error::Failed(r#"Required flag "files" not set"#.to_owned()));
    };
    options.files = files;
    if unittest::unit_test(&options) { Err(Error::Failed("unittest failed".to_owned())) } else { Ok(()) }
}
