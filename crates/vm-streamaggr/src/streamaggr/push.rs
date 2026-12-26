//! The reusable buffers of a push.
use std::cell::Cell;

use vm_protocol::prompb::Label;

use super::label_cache::LabelCache;

/// A sample to aggregate; the key of its series is a range of a shared buffer.
#[derive(Clone, Copy)]
pub(super) struct Rec {
    pub start: u32,
    pub end: u32,
    pub value: f64,
    pub timestamp: i64,
}

impl Rec {
    pub fn key<'a>(&self, keys: &'a [u8]) -> &'a [u8] {
        &keys[self.start as usize..self.end as usize]
    }
}

#[derive(Default)]
pub(super) struct PushCtx {
    /// The compressed keys of the series.
    pub keys: Vec<u8>,
    pub blue: Vec<Rec>,
    pub green: Vec<Rec>,
    pub labels: Vec<Label<'static>>,
    pub input_labels: Vec<Label<'static>>,
    pub output_labels: Vec<Label<'static>>,
    /// A temporary buffer for the compressed output labels.
    pub tmp: Vec<u8>,
    pub label_cache: LabelCache,
}

/// Empties `v`, so it can hold labels of other buffers. The allocation is kept.
pub(super) fn recycle<'b>(mut v: Vec<Label<'_>>) -> Vec<Label<'b>> {
    v.clear();
    v.into_iter().map(|_| unreachable!()).collect()
}

thread_local! {
    static PUSH_CTX: Cell<Option<Box<PushCtx>>> = const { Cell::new(None) };
}

/// Calls `f` with the buffers of this thread, emptied.
pub(super) fn with_push_ctx<R>(f: impl FnOnce(&mut PushCtx) -> R) -> R {
    // A large request mustn't raise the memory usage for good.
    const MAX_KEPT: usize = 1 << 20;
    let mut ctx = PUSH_CTX.take().unwrap_or_default();
    ctx.keys.clear();
    ctx.blue.clear();
    ctx.green.clear();
    let r = f(&mut ctx);
    if ctx.keys.capacity() <= MAX_KEPT && ctx.blue.capacity() + ctx.green.capacity() <= MAX_KEPT / 16 {
        PUSH_CTX.set(Some(ctx));
    } else {
        // The label cache has a bounded size and is worth keeping.
        let label_cache = std::mem::take(&mut ctx.label_cache);
        PUSH_CTX.set(Some(Box::new(PushCtx { label_cache, ..PushCtx::default() })));
    }
    r
}
