//! Searching in a table.
use anyhow::{Context, Result};

use super::heap;
use super::part_search::{PartSearch, State};
use super::part_wrapper::Parts;
use super::table::Table;

#[cfg(test)]
mod tests;

/// A cursor over the sorted items of a [`Table`].
///
/// It sees the data which was visible at the time of [`TableSearch::init`] and keeps it readable. Dropping it
/// closes it. All the searches must be closed before the table is closed.
///
/// It is worth reusing a `TableSearch` for multiple searches, since it owns big buffers.
#[derive(Default)]
pub struct TableSearch {
    /// Searches in the first `parts_count` elements are active. The others are kept for their buffers.
    part_searches: Vec<PartSearch>,
    parts_count: usize,
    /// The indexes of `part_searches` with items left, ordered by the current item.
    heap: Vec<u32>,
    parts: Parts,
    state: State,
    /// Whether the current item must be returned by the next [`TableSearch::next_item`].
    is_item_pending: bool,
}

impl TableSearch {
    /// Creates a search in `tb`. See [`TableSearch::init`].
    pub fn new(tb: &Table, sparse: bool) -> Self {
        let mut ts = Self::default();
        ts.init(tb, sparse);
        ts
    }

    /// Prepares for searching in `tb`, closing the previous search.
    ///
    /// Set `sparse` for searches which read many blocks without reading them again soon. They use a separate cache,
    /// so they don't evict frequently used blocks.
    pub fn init(&mut self, tb: &Table, sparse: bool) {
        self.must_close();
        tb.append_parts(&mut self.parts);
        self.parts_count = self.parts.len();
        if self.part_searches.len() < self.parts_count {
            self.part_searches.resize_with(self.parts_count, PartSearch::default);
        }
        for (ps, pw) in self.part_searches.iter_mut().zip(self.parts.drain(..)) {
            ps.init(pw, sparse);
        }
    }

    /// Releases the parts of the table.
    pub fn must_close(&mut self) {
        for ps in &mut self.part_searches[..self.parts_count] {
            ps.reset();
        }
        self.parts_count = 0;
        self.heap.clear();
        self.state = State::Ok;
        self.is_item_pending = false;
    }

    /// The current item after [`TableSearch::next_item`] or [`TableSearch::first_item_with_prefix`] returned true.
    #[inline]
    pub fn item(&self) -> &[u8] {
        self.heap.first().map_or(&[], |&i| self.part_searches[i as usize].item())
    }

    /// Moves to the first item greater or equal to `k`, which is returned by the next [`TableSearch::next_item`].
    ///
    /// Errors are returned there too. They are permanent until the next [`TableSearch::init`].
    pub fn seek(&mut self, k: &[u8]) {
        if matches!(self.state, State::Failed(_)) {
            return;
        }
        let result = self.seek_internal(k).with_context(|| format!("cannot seek {:?}", k.escape_ascii().to_string()));
        self.is_item_pending = matches!(result, Ok(true));
        self.state = State::from_result(result);
    }

    fn seek_internal(&mut self, k: &[u8]) -> Result<bool> {
        self.heap.clear();
        for (i, ps) in self.part_searches[..self.parts_count].iter_mut().enumerate() {
            ps.seek(k);
            if ps.next_item()? {
                self.heap.push(i as u32);
            }
        }
        heap::init(&mut self.heap, less(&self.part_searches));
        Ok(!self.heap.is_empty())
    }

    /// Moves to the first item with the given prefix. Returns false if there is no such item.
    pub fn first_item_with_prefix(&mut self, prefix: &[u8]) -> Result<bool> {
        self.seek(prefix);
        Ok(self.next_item()? && self.item().starts_with(prefix))
    }

    /// Advances to the next item. Returns false if there are no more items.
    ///
    /// [`TableSearch::seek`] must be called before.
    #[inline]
    pub fn next_item(&mut self) -> Result<bool> {
        if self.state != State::Ok {
            return self.state.check();
        }
        if std::mem::take(&mut self.is_item_pending) {
            return Ok(true);
        }
        let Some(&top) = self.heap.first() else { return Ok(false) };
        match self.part_searches[top as usize].next_item() {
            Ok(true) => heap::fix_top(&mut self.heap, less(&self.part_searches)),
            Ok(false) => {
                heap::pop(&mut self.heap, less(&self.part_searches));
                if self.heap.is_empty() {
                    self.state = State::Eof;
                    return Ok(false);
                }
            }
            Err(e) => {
                let e = e.context("cannot obtain the next block to search in the table");
                self.state = State::from_result(Err(e));
                return self.state.check();
            }
        }
        Ok(true)
    }
}

/// Compares the current items of the searches with the given indexes.
fn less(part_searches: &[PartSearch]) -> impl Fn(u32, u32) -> bool {
    |a, b| part_searches[a as usize].item() < part_searches[b as usize].item()
}
