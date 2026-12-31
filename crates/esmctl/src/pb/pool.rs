//! Bars which are drawn below each other.
use std::io::Write;
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use parking_lot::Mutex;

use super::text::cell_count;
use super::{DEFAULT_WIDTH, ProgressBar, REFRESH_RATE, Shared};
use crate::terminal::{self, terminal_size};

#[derive(Default)]
pub struct Pool {
    bars: Mutex<Vec<Arc<Shared>>>,
    writer: Mutex<Option<(Sender<()>, JoinHandle<()>)>>,
}

impl Pool {
    /// Adds a bar which isn't started.
    pub fn add(&self, bar: &ProgressBar) {
        self.bars.lock().push(Arc::clone(&bar.shared));
    }

    /// Starts writing all the bars to stderr. Fails without a terminal, whose echo is turned off.
    pub fn start(&'static self) -> Result<()> {
        terminal::disable_echo()?;
        let (stop, stopped) = bounded(0);
        let thread = std::thread::Builder::new().name("progress-bars".to_owned());
        let thread = thread.spawn(move || self.write_periodically(&stopped)).context("cannot start progress bars")?;
        *self.writer.lock() = Some((stop, thread));
        Ok(())
    }

    fn write_periodically(&self, stopped: &Receiver<()>) {
        // The number of the lines written before.
        let mut lines = None;
        while stopped.recv_timeout(REFRESH_RATE) == Err(RecvTimeoutError::Timeout) {
            lines = Some(self.write(lines));
        }
        if lines.is_none() {
            lines = Some(self.write(None));
        }
        self.write(lines);
    }

    /// Overwrites the previous `lines`. Returns the number of the new ones.
    fn write(&self, lines: Option<usize>) -> usize {
        let (rows, cols) = terminal_size().unwrap_or((0, DEFAULT_WIDTH));
        let bars = self.bars.lock();
        // Bars which don't fit are hidden.
        let hidden = if rows > 0 { bars.len().saturating_sub(rows) } else { 0 };
        let bars = &bars[hidden..];
        let mut out = match lines {
            Some(lines) if lines > 0 => format!("\x1b[{lines}A"),
            _ => String::new(),
        };
        for bar in bars {
            let text = bar.render(cols);
            let padding = " ".repeat(cols.saturating_sub(cell_count(&text)));
            out += &format!("\r{text}{padding}\n");
        }
        if lines.is_some_and(|lines| bars.len() < lines) {
            // Erase the lines of the bars which are hidden now.
            out += "\r\x1b[J";
        }
        let _ = std::io::stderr().lock().write_all(out.as_bytes());
        bars.len()
    }

    /// Writes the final state and stops.
    pub fn stop(&self) {
        if let Some((stop, thread)) = self.writer.lock().take() {
            drop(stop);
            let _ = thread.join();
        }
        terminal::restore_echo();
    }
}
