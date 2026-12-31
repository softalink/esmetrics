//! Parallel creating, opening and writing of files, for high-latency storage.
use std::io;
use std::path::PathBuf;

use esm_runtime::panicf;

use super::{Reader, Writer};
use crate::fs::fsutil::run_parallel;

/// Creates files in parallel.
#[derive(Default)]
pub struct ParallelFileCreator<'a> {
    tasks: Vec<(PathBuf, &'a mut Option<Writer>, bool)>,
}

impl<'a> ParallelFileCreator<'a> {
    pub fn new() -> Self {
        Self { tasks: Vec::new() }
    }

    /// Registers the file at `path` to be created into `writer`.
    pub fn add(&mut self, path: impl Into<PathBuf>, writer: &'a mut Option<Writer>, nocache: bool) {
        self.tasks.push((path.into(), writer, nocache));
    }

    pub fn run(self) {
        run_parallel(self.tasks, |(path, writer, nocache)| *writer = Some(Writer::must_create(path, nocache)));
    }
}

/// Opens files in parallel.
#[derive(Default)]
pub struct ParallelFileOpener<'a> {
    tasks: Vec<(PathBuf, &'a mut Option<Reader>, bool)>,
}

impl<'a> ParallelFileOpener<'a> {
    pub fn new() -> Self {
        Self { tasks: Vec::new() }
    }

    /// Registers the file at `path` to be opened into `reader`.
    pub fn add(&mut self, path: impl Into<PathBuf>, reader: &'a mut Option<Reader>, nocache: bool) {
        self.tasks.push((path.into(), reader, nocache));
    }

    pub fn run(self) {
        run_parallel(self.tasks, |(path, reader, nocache)| *reader = Some(Reader::must_open(path, nocache)));
    }
}

type Source<'a> = Box<dyn FnOnce(&mut Writer) -> io::Result<()> + Send + 'a>;

/// Writes whole files in parallel.
#[derive(Default)]
pub struct ParallelStreamWriter<'a> {
    tasks: Vec<(PathBuf, Source<'a>)>,
}

impl<'a> ParallelStreamWriter<'a> {
    pub fn new() -> Self {
        Self { tasks: Vec::new() }
    }

    /// Registers the file at `path` to be written by `source` (Go's `io.WriterTo`).
    pub fn add(&mut self, path: impl Into<PathBuf>, source: impl FnOnce(&mut Writer) -> io::Result<()> + Send + 'a) {
        self.tasks.push((path.into(), Box::new(source)));
    }

    pub fn run(self) {
        run_parallel(self.tasks, |(path, source)| {
            let mut f = Writer::must_create(&path, false);
            if let Err(e) = source(&mut f) {
                // The file is kept for investigation.
                f.must_close();
                panicf!("FATAL: cannot write data to {path:?}: {e}");
            }
            f.must_close();
        });
    }
}
