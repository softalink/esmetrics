//! Parallel opening and closing, which speeds up high-latency storage such as NFS or Ceph.
use std::path::PathBuf;

use super::fsutil::run_parallel;
use super::{ReaderAt, must_file_size};

struct OpenTask<'a> {
    path: PathBuf,
    reader: &'a mut Option<ReaderAt>,
    file_size: &'a mut u64,
    advise_random_read: bool,
}

/// Opens [`ReaderAt`] files in parallel.
#[derive(Default)]
pub struct ParallelReaderAtOpener<'a> {
    tasks: Vec<OpenTask<'a>>,
}

impl<'a> ParallelReaderAtOpener<'a> {
    pub fn new() -> Self {
        Self { tasks: Vec::new() }
    }

    /// Registers the file at `path` to be opened into `reader`, with its size stored into `file_size`.
    pub fn add(
        &mut self,
        path: impl Into<PathBuf>,
        reader: &'a mut Option<ReaderAt>,
        file_size: &'a mut u64,
        advise_random_read: bool,
    ) {
        self.tasks.push(OpenTask { path: path.into(), reader, file_size, advise_random_read });
    }

    /// Executes all the registered tasks.
    pub fn run(self) {
        run_parallel(self.tasks, |task| {
            *task.file_size = must_file_size(&task.path);
            *task.reader = Some(ReaderAt::open(task.path).with_advise_random_read(task.advise_random_read));
        });
    }
}

/// Closes (drops) all the items in parallel, which flushes their data faster.
pub fn must_close_parallel<T: Send>(items: impl IntoIterator<Item = T>) {
    run_parallel(items, drop);
}
