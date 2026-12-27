//! The command line of `github.com/urfave/cli/v2`, as far as vmctl uses it.
mod flag;
mod help;
mod parse;

use anyhow::{Result, anyhow};
use vm_runtime::buildinfo;

pub use flag::{Flag, Kind};
use help::HelpCommand;
use parse::FlagSet;
pub use parse::parse_go_duration;

use crate::gotime::Time;
use crate::stdlog::print_stdout;

/// A command such as `vmctl influx`.
pub struct Command {
    pub name: &'static str,
    pub usage: &'static str,
    pub flags: Vec<Flag>,
    pub action: fn(&Context) -> Result<()>,
}

/// The application with its commands.
pub struct App {
    pub name: &'static str,
    pub usage: &'static str,
    pub commands: Vec<Command>,
    /// Is called before the action of a command.
    pub before: fn(&Context),
}

/// An error which ends the program with the given exit code. Its text is shown without a timestamp.
#[derive(Debug)]
pub struct Exit {
    pub code: i32,
    pub message: String,
}

impl std::fmt::Display for Exit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Exit {}

/// `cli.Exit`
pub fn exit(message: String, code: i32) -> anyhow::Error {
    anyhow!(Exit { code, message })
}

/// The flags and the arguments of the running command.
pub struct Context {
    flags: FlagSet,
    pub args: Vec<String>,
}

impl Context {
    pub fn string(&self, name: &str) -> String {
        self.flags.string(name)
    }

    pub fn strings(&self, name: &str) -> Vec<String> {
        self.flags.strings(name)
    }

    pub fn bool(&self, name: &str) -> bool {
        self.flags.bool(name)
    }

    /// The value of a flag with a signed or an unsigned integer.
    pub fn int(&self, name: &str) -> i64 {
        self.flags.int(name)
    }

    pub fn float(&self, name: &str) -> f64 {
        self.flags.float(name)
    }

    /// In nanoseconds.
    pub fn duration(&self, name: &str) -> i64 {
        self.flags.duration(name)
    }

    pub fn timestamp(&self, name: &str) -> Option<Time> {
        self.flags.timestamp(name)
    }
}

/// What the `help` command is called for.
#[derive(Clone, Copy)]
enum Parent<'a> {
    App,
    Command(&'a Command),
    /// Another `help` command.
    Help(HelpCommand<'a>),
}

fn is_help_name(name: Option<&String>) -> bool {
    name.is_some_and(|n| n == "help" || n == "h")
}

/// Shows the error and ends the program if an action asks for this.
fn handle_exit(result: Result<()>) -> Result<()> {
    if let Err(e) = &result
        && let Some(Exit { code, message }) = e.downcast_ref()
    {
        crate::stdlog::write(&format!("{message}\n"));
        std::process::exit(*code);
    }
    result
}

fn show_incorrect_usage(message: &str) {
    print_stdout(&format!("Incorrect Usage: {message}\n\n"));
}

impl App {
    /// Runs the command in `args`, which are preceded by the name of the program.
    pub fn run(&self, args: &[String]) -> Result<()> {
        let root_flags = help::root_flags();
        let args = args.get(1..).unwrap_or_default();
        let (flags, args) = parse::parse(&root_flags, args).map_err(|e| {
            show_incorrect_usage(&e);
            print_stdout(&help::app_help(self));
            anyhow!(e)
        })?;
        if flags.bool("help") {
            return self.show_help(Parent::App, args.first(), false);
        }
        if flags.has("version") && flags.bool("version") {
            print_stdout(&format!("{} version {}\n", self.name, buildinfo::version()));
            return Ok(());
        }
        if is_help_name(args.first()) {
            return self.run_help(HelpCommand { command: None }, Parent::App, &args[1..]);
        }
        match args.first().and_then(|name| self.commands.iter().find(|c| c.name == name)) {
            Some(command) => self.run_command(command, &args[1..]),
            None => handle_exit(self.show_help(Parent::App, args.first(), false)),
        }
    }

    fn run_command(&self, command: &Command, args: &[String]) -> Result<()> {
        let mut all_flags = command.flags.clone();
        all_flags.push(help::help_flag());
        let (flags, args) = parse::parse(&all_flags, args).map_err(|e| {
            show_incorrect_usage(&e);
            print_stdout(&help::command_help(self, command, true));
            anyhow!(e)
        })?;
        if flags.bool("help") {
            return self.show_help(Parent::Command(command), args.first(), false);
        }
        let missing: Vec<&str> =
            command.flags.iter().filter(|f| f.is_required && !flags.is_set(&f.name)).map(|f| f.name.as_str()).collect();
        if !missing.is_empty() {
            // The missing flags are more important than an unknown topic.
            let _ = self.show_help(Parent::Command(command), args.first(), false);
            let (plural, names) = (if missing.len() == 1 { "" } else { "s" }, missing.join(", "));
            return Err(anyhow!("Required flag{plural} {names:?} not set"));
        }
        let ctx = Context { flags, args };
        (self.before)(&ctx);
        if is_help_name(ctx.args.first()) {
            return self.run_help(HelpCommand { command: Some(command) }, Parent::Command(command), &ctx.args[1..]);
        }
        handle_exit((command.action)(&ctx))
    }

    fn run_help(&self, this: HelpCommand<'_>, parent: Parent<'_>, args: &[String]) -> Result<()> {
        let (flags, args) = parse::parse(&[help::help_flag()], args).map_err(|e| {
            show_incorrect_usage(&e);
            print_stdout(&this.help(self, true));
            anyhow!(e)
        })?;
        if flags.bool("help") {
            return self.show_help(parent, args.first(), true);
        }
        if is_help_name(args.first()) {
            return self.run_help(this, Parent::Help(this), &args[1..]);
        }
        handle_exit(self.show_help(parent, args.first(), true))
    }

    /// Shows the help of a command below `parent`, or the one of `parent` itself without a topic.
    ///
    /// The help of the `help` command depends on whether it was called.
    fn show_help(&self, parent: Parent<'_>, topic: Option<&String>, is_help_called: bool) -> Result<()> {
        let topic = topic.filter(|t| !t.is_empty());
        let text = match (parent, topic) {
            (Parent::App, None) => help::app_help(self),
            (Parent::Command(command), None) => help::command_help(self, command, false),
            (Parent::Help(help), None) => help.help(self, false),
            (Parent::Command(command), Some(_)) if is_help_name(topic) => {
                HelpCommand { command: Some(command) }.help(self, is_help_called)
            }
            (Parent::App, Some(_)) if is_help_name(topic) => {
                let text = HelpCommand { command: None }.help(self, is_help_called);
                if is_help_called { text } else { text.replace("    help", "   ") }
            }
            (Parent::App, Some(topic)) => match self.commands.iter().find(|c| c.name == topic) {
                Some(command) => help::command_help(self, command, false),
                None => return Err(exit(format!("No help topic for '{topic}'"), 3)),
            },
            (_, Some(topic)) => return Err(exit(format!("No help topic for '{topic}'"), 3)),
        };
        print_stdout(&text);
        Ok(())
    }
}
