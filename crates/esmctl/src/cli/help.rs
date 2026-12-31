//! The help texts.
use esm_runtime::buildinfo;

use super::flag::{Flag, Kind};
use super::{App, Command};

/// The `help` command, which exists for the application and for each command.
#[derive(Clone, Copy)]
pub struct HelpCommand<'a> {
    pub command: Option<&'a Command>,
}

const HELP_USAGE: &str = "Shows a list of commands or help for one command";

pub fn help_flag() -> Flag {
    Flag { alias: "h", default_text: Some(""), ..Flag::new("help", Kind::Bool(false), "show help") }
}

/// The global flags. There is no `--version` in builds without a version.
pub fn root_flags() -> Vec<Flag> {
    let version =
        Flag { alias: "v", default_text: Some(""), ..Flag::new("version", Kind::Bool(false), "print the version") };
    let mut flags = vec![help_flag()];
    if !buildinfo::version().is_empty() {
        flags.push(version);
    }
    flags
}

/// Aligns the usages in consecutive lines with flags. The other lines of a usage aren't aligned.
fn format_flags(flags: &[Flag]) -> String {
    let mut lines: Vec<(String, Option<String>)> = Vec::new();
    for flag in flags {
        let (names, usage) = flag.help();
        let mut usage = usage.split('\n');
        lines.push((format!("   {names}"), usage.next().map(str::to_owned)));
        lines.extend(
            usage.map(|line| if line.is_empty() { (String::new(), None) } else { (format!("      {line}"), None) }),
        );
    }
    let mut out = String::new();
    for block in lines.chunk_by(|a, b| a.1.is_some() == b.1.is_some()) {
        let width = block.iter().map(|(names, _)| names.chars().count()).max().unwrap_or(0) + 2;
        for (text, usage) in block {
            match usage {
                Some(usage) => out += &format!("\n{text:width$}{usage}"),
                None => out += &format!("\n{text}"),
            }
        }
    }
    out
}

fn format_commands<'a>(commands: impl Iterator<Item = (&'a str, &'a str)> + Clone) -> String {
    let width = commands.clone().map(|(name, _)| name.len()).max().unwrap_or(0) + 2;
    commands.map(|(name, usage)| format!("\n   {name:width$}{usage}")).collect()
}

/// The `COMMANDS` section of commands, which have no other command than `help`.
fn help_command_section() -> String {
    format!("\n\nCOMMANDS:{}", format_commands([("help, h", HELP_USAGE)].into_iter()))
}

pub fn app_help(app: &App) -> String {
    let version = match buildinfo::version() {
        "" => String::new(),
        version => format!("\n\nVERSION:\n   {version}"),
    };
    let commands = app.commands.iter().map(|c| (c.name, c.usage)).chain([("help, h", HELP_USAGE)]);
    let App { name, usage, .. } = app;
    format!(
        "NAME:\n   {name} - {usage}\n\nUSAGE:\n   {name} [global options] command [command options]{version}\n\n\
         COMMANDS:{}\n\nGLOBAL OPTIONS:{}\n",
        format_commands(commands),
        format_flags(&root_flags()),
    )
}

/// `with_commands` lists the `help` command, which Go does only after a wrong usage.
pub fn command_help(app: &App, command: &Command, with_commands: bool) -> String {
    let name = format!("{} {}", app.name, command.name);
    let commands = if with_commands { help_command_section() } else { String::new() };
    let flags: Vec<Flag> = command.flags.iter().cloned().chain([help_flag()]).collect();
    format!(
        "NAME:\n   {name} - {}\n\nUSAGE:\n   {name} [command options]{commands}\n\nOPTIONS:{}\n",
        command.usage,
        format_flags(&flags),
    )
}

impl HelpCommand<'_> {
    pub fn help(&self, app: &App, with_commands: bool) -> String {
        // Go doesn't know the full name of the global command.
        let name = self.command.map_or_else(|| " help".to_owned(), |c| format!("{} {} help", app.name, c.name));
        let commands = if with_commands { help_command_section() } else { String::new() };
        format!(
            "NAME:\n   {name} - {HELP_USAGE}\n\nUSAGE:\n   {name} [command options] [command]{commands}\n\nOPTIONS:{}\n",
            format_flags(&[help_flag()]),
        )
    }
}
