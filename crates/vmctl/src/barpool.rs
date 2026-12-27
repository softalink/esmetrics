//! `app/vmctl/barpool`: the global pool of progress bars, which are rendered altogether.
use std::io::{self, Read};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;

use crate::pb::{Pool, ProgressBar, Template};

static IS_DISABLED: AtomicBool = AtomicBool::new(false);
static POOL: LazyLock<Pool> = LazyLock::new(Pool::default);

/// Makes all the bars no-ops.
pub fn disable() {
    IS_DISABLED.store(true, Ordering::Relaxed);
}

fn is_disabled() -> bool {
    IS_DISABLED.load(Ordering::Relaxed)
}

/// A progress bar, or nothing if they are disabled.
#[derive(Default)]
pub struct Bar(Option<ProgressBar>);

impl Bar {
    pub fn add(&self, n: i64) {
        if let Some(bar) = &self.0 {
            bar.add(n);
        }
    }

    pub fn increment(&self) {
        self.add(1);
    }

    pub fn start(&self) {
        if let Some(bar) = &self.0 {
            bar.start();
        }
    }

    pub fn finish(&self) {
        if let Some(bar) = &self.0 {
            bar.finish();
        }
    }

    /// Lets the bar count bytes from now on. Returns false if there is no bar.
    pub fn count_bytes(&self) -> bool {
        self.0.as_ref().inspect(|bar| bar.use_bytes()).is_some()
    }
}

/// Counts the bytes read.
pub struct ProxyReader<'a, R> {
    pub reader: R,
    pub bar: Option<&'a Bar>,
}

impl<R: Read> Read for ProxyReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.reader.read(buf)?;
        if let Some(bar) = self.bar {
            bar.add(n as i64);
        }
        Ok(n)
    }
}

/// Stops the pool when dropped.
pub struct Running(());

impl Drop for Running {
    fn drop(&mut self) {
        if !is_disabled() {
            POOL.stop();
        }
    }
}

/// Starts the global pool. Must be called after all progress bars were added.
pub fn start() -> Result<Running> {
    if !is_disabled() {
        POOL.start()?;
    }
    Ok(Running(()))
}

fn add(template: Template, total: usize) -> Bar {
    if is_disabled() {
        return Bar(None);
    }
    let bar = ProgressBar::new(template, total as i64);
    POOL.add(&bar);
    Bar(Some(bar))
}

/// Adds a bar with the title to the global pool.
pub fn add_with_title(title: &str, total: usize) -> Bar {
    add(Template::Titled(title.to_owned()), total)
}

/// Adds the bar of a worker of the importer to the global pool.
pub fn add_worker(i: u8) -> Bar {
    add(Template::Worker(i), 0)
}

/// Returns a bar which doesn't belong to the pool.
pub fn new_single_progress(template: Template, total: usize) -> Bar {
    if is_disabled() { Bar(None) } else { Bar(Some(ProgressBar::new(template, total as i64))) }
}
