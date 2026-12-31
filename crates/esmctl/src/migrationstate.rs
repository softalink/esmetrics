//! `app/vmctl/migrationstate`: tracks finished units of migration work and persists them on disk, so that an
//! interrupted migration can be continued.
use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};

use anyhow::{Context, Result, bail};
use esm_runtime::redact;
use parking_lot::Mutex;
use serde::Serialize;

use crate::logf;

/// A unit of work: the data of a metric of a tenant on a time range.
#[derive(Clone, Debug, Default)]
pub struct Unit {
    pub tenant: String,
    pub metric_name: String,
    pub min_timestamp: i64,
    pub max_timestamp: i64,
}

/// The representation in the state file.
impl fmt::Display for Unit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tenant = if self.tenant.is_empty() { "-" } else { &self.tenant };
        write!(f, "{tenant} {} {} {}", self.min_timestamp, self.max_timestamp, self.metric_name)
    }
}

/// A valid line is `<tenant> <start> <end> <metric>`, e.g. `0:0 1788220800000 1792673981569 go_info`.
fn is_valid_state_line(line: &str) -> bool {
    let fields: Vec<&str> = line.splitn(4, ' ').collect();
    let [tenant, start, end, metric] = fields[..] else { return false };
    let is_int = |s: &str| s.parse::<i64>().is_ok();
    !tenant.is_empty() && !metric.is_empty() && is_int(start) && is_int(end)
}

/// Marshals `v` like Go's `json.Marshal`, which escapes some more characters.
pub fn go_json(v: &impl Serialize) -> Result<String> {
    let s = serde_json::to_string(v)?;
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    Ok(out)
}

/// Finished units of work in an append-only file.
///
/// The first line of the file is the migration params in JSON. Every next line is a finished unit.
#[derive(Debug)]
pub struct State {
    path: String,
    /// The units found by [`load`](Self::load).
    done: HashSet<String>,
    file: Mutex<File>,
}

impl State {
    /// Loads the state from `path` and opens it for appending finished units.
    ///
    /// `params` identify the migration and are stored in the first line of the file. The file is created if it doesn't
    /// exist. A file with different params is an error.
    pub fn load(path: &str, params: &impl Serialize) -> Result<State> {
        let header = go_json(params).context("cannot marshal state params")?;
        let data = match std::fs::read(path) {
            Ok(data) => data,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let state = State::open(path, HashSet::new())?;
                let written = state.file.lock().write_all(format!("{header}\n").as_bytes());
                written.with_context(|| format!("cannot write header to state file {path:?}"))?;
                return Ok(state);
            }
            Err(e) => return Err(e).context("cannot read state file"),
        };

        // Each append ends with \n. If it is missing, then vmctl didn't finish the last append, which is discarded.
        let len = data.iter().rposition(|&b| b == b'\n').map_or(0, |n| n + 1);
        let (complete, incomplete) = data.split_at(len);
        let mut lines = complete.split_inclusive(|&b| b == b'\n').map(|l| String::from_utf8_lossy(&l[..l.len() - 1]));
        let first_line = lines.next().unwrap_or(Cow::Borrowed(""));
        if first_line != header {
            bail!(
                "unexpected header in state file {path:?}; got {:?}; want {header:?}; remove the file to start the \
                 migration over",
                // Go stores addresses with their credentials.
                redact::url(&first_line)
            );
        }
        if !incomplete.is_empty() {
            let line = String::from_utf8_lossy(incomplete);
            logf!("WARNING: incomplete last line {line:?} in {path:?}; removing it");
            let truncated = OpenOptions::new().write(true).open(path).and_then(|f| f.set_len(len as u64));
            truncated.with_context(|| format!("cannot remove incomplete last line from state file {path:?}"))?;
        }
        let mut done = HashSet::new();
        for (i, line) in lines.enumerate() {
            if is_valid_state_line(&line) {
                done.insert(line.into_owned());
            } else {
                logf!("WARNING: invalid state line {}: {line:?} in {path:?}; skipping it", i + 1);
            }
        }
        State::open(path, done)
    }

    fn open(path: &str, done: HashSet<String>) -> Result<State> {
        let file = OpenOptions::new().append(true).create(true).open(path).context("cannot open state file")?;
        Ok(State { path: path.to_owned(), done, file: Mutex::new(file) })
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// The number of finished units loaded from the state file.
    pub fn done_count(&self) -> usize {
        self.done.len()
    }

    /// Whether `u` was finished when the state was loaded.
    pub fn is_done(&self, u: &Unit) -> bool {
        self.done.contains(&u.to_string())
    }

    /// Appends `u` to the state file. This isn't visible to [`is_done`](Self::is_done), which is called before.
    pub fn mark_done(&self, u: &Unit) -> Result<()> {
        let written = self.file.lock().write_all(format!("{u}\n").as_bytes());
        written.with_context(|| format!("cannot write to state file {:?}", self.path))
    }
}

#[cfg(test)]
mod tests;
