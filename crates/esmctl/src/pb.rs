//! The progress bars of `github.com/cheggaaa/pb/v3`, with the few templates vmctl uses.
mod elements;
mod pool;
mod text;

use std::io::{IsTerminal, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, bounded, tick};
use parking_lot::Mutex;

use crate::terminal::{is_stdout_terminal, terminal_size};
use elements::Speed;
pub use pool::Pool;
use text::{cell_count, strip_string, without_escapes};

const DEFAULT_WIDTH: usize = 100;
const REFRESH_RATE: Duration = Duration::from_millis(200);

/// What a bar shows.
#[derive(Clone, Debug)]
pub enum Template {
    /// The counters, the bar, the percentage and the speed.
    Default,
    /// The same without the speed, but with a title.
    Titled(String),
    /// The counters and the speed of a single process.
    SingleProcess,
    /// The speed of the worker with the given number.
    Worker(u8),
}

/// A progress bar. It is written to stderr while it is started, unless it belongs to a [`Pool`].
pub struct ProgressBar {
    shared: Arc<Shared>,
    writer: Mutex<Option<(Sender<()>, JoinHandle<()>)>>,
}

struct Shared {
    template: Template,
    /// Go decides this when the bar is created.
    ends_with_newline: bool,
    current: AtomicI64,
    total: i64,
    /// Show the counters as sizes.
    is_bytes: AtomicBool,
    finished: AtomicBool,
    state: Mutex<State>,
}

/// What rendering changes.
#[derive(Default)]
struct State {
    speed: Speed,
    /// The next item of a cycle.
    cycle: usize,
}

/// The colors are off if the output isn't a terminal or if the user doesn't want them.
fn has_colors() -> bool {
    let env = |name: &str| std::env::var_os(name).unwrap_or_default();
    env("NO_COLOR").is_empty() && env("TERM") != "dumb" && is_stdout_terminal()
}

fn colored(color: u8, s: &str) -> String {
    if has_colors() { format!("\x1b[{color}m{s}\x1b[0m") } else { s.to_owned() }
}

const GREEN: u8 = 32;
const BLUE: u8 = 34;

impl Shared {
    fn cycle(state: &mut State, items: &[&str]) -> String {
        let item = items[state.cycle % items.len()];
        state.cycle = state.cycle % items.len() + 1;
        item.to_owned()
    }

    /// Renders the bar for a terminal with the given width.
    fn render(&self, width: usize) -> String {
        let finished = self.finished.load(Ordering::Relaxed);
        let current = self.current.load(Ordering::Relaxed);
        let state = &mut *self.state.lock();
        let format = |n: i64| elements::format_number(n, self.is_bytes.load(Ordering::Relaxed));
        let counters = elements::counters(current, self.total, format);
        let mut speed = |unit: &str| state.speed.render(current, finished, unit, format);
        let end = if self.ends_with_newline { "\n" } else { "" };
        let (before, after, chars) = match &self.template {
            Template::Default => {
                let percent = elements::percent(current, self.total);
                (format!("{counters} "), format!(" {percent} {}{end}", speed("p/s")), elements::default_bar())
            }
            Template::Titled(title) => {
                let title = colored(BLUE, &format!("{title}:"));
                let percent = elements::percent(current, self.total);
                (format!("{title} {counters} "), format!(" {percent}{end}"), ["[", "█", "█", "▒", "]"])
            }
            Template::SingleProcess => {
                let speed = speed("p/s");
                let cycle = Self::cycle(state, &["↖", "↗", "↘", "↙"]);
                return format!("Total: {counters} {cycle} Speed: {speed} {end}");
            }
            Template::Worker(i) => {
                let title = colored(GREEN, &format!("VM worker {i}:"));
                let speed = speed("samples/s");
                let cycle = Self::cycle(state, &["←", "↖", "↑", "↗", "→", "↘", "↓", "↙"]);
                return format!("{title}{cycle} {speed}{end}");
            }
        };
        let static_width = cell_count(&before) + cell_count(&after);
        if width <= static_width {
            return strip_string(&format!("{before}{after}"), width);
        }
        let bar = elements::bar(current, self.total, finished, width - static_width, chars);
        format!("{before}{bar}{after}")
    }

    /// Writes the bar to stderr. The final state stays there.
    fn write(&self, is_final: bool) {
        let width = terminal_size().map_or(DEFAULT_WIDTH, |(_, cols)| cols);
        let mut out = self.render(width);
        let is_terminal = std::io::stderr().is_terminal();
        if is_terminal {
            let padding = width.saturating_sub(cell_count(&out));
            out = format!("\r{out}{}{}", " ".repeat(padding), if is_final { "\n" } else { "" });
        } else {
            out = without_escapes(&out);
        }
        // There is nobody to tell about a failure.
        let _ = std::io::stderr().lock().write_all(out.as_bytes());
    }
}

impl ProgressBar {
    pub fn new(template: Template, total: i64) -> ProgressBar {
        let shared = Shared {
            // Go adds the newline to the templates of vmctl only.
            ends_with_newline: !matches!(template, Template::Default) && !is_stdout_terminal(),
            template,
            current: AtomicI64::new(0),
            total,
            is_bytes: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            state: Mutex::default(),
        };
        ProgressBar { shared: Arc::new(shared), writer: Mutex::new(None) }
    }

    /// Starts writing the bar periodically.
    pub fn start(&self) {
        let mut writer = self.writer.lock();
        if writer.is_some() {
            return;
        }
        let (stop, stopped): (Sender<()>, Receiver<()>) = bounded(0);
        let shared = Arc::clone(&self.shared);
        let thread = std::thread::Builder::new().name("progress-bar".to_owned()).spawn(move || {
            let ticker = tick(REFRESH_RATE);
            loop {
                crossbeam_channel::select! {
                    recv(ticker) -> _ => shared.write(false),
                    recv(stopped) -> _ => return shared.write(true),
                }
            }
        });
        // The migration works without a bar, too.
        *writer = thread.ok().map(|thread| (stop, thread));
    }

    /// Writes the final state and stops.
    pub fn finish(&self) {
        if self.shared.finished.swap(true, Ordering::Relaxed) {
            return;
        }
        if let Some((stop, thread)) = self.writer.lock().take() {
            drop(stop);
            let _ = thread.join();
        }
    }

    pub fn add(&self, n: i64) {
        self.shared.current.fetch_add(n, Ordering::Relaxed);
    }

    /// Shows sizes from now on.
    pub fn use_bytes(&self) {
        self.shared.is_bytes.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests;
