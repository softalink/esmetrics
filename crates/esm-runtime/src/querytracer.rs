//! `lib/querytracer`: tree-like query traces.
use std::fmt::{Arguments, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;

use crate::{buildinfo, clock, flag};

flag!(
    DENY_QUERY_TRACING: bool,
    "denyQueryTracing",
    false,
    "Whether to disable the ability to trace queries. See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#query-tracing"
);

#[derive(Default)]
struct State {
    done_nanos: i64,
    message: String,
    children: Vec<Arc<Node>>,
}

struct Node {
    is_done: AtomicBool,
    start_nanos: i64,
    state: Mutex<State>,
    /// A span added with `add_json`; the other fields are unused then.
    span: Option<Span>,
}

#[derive(Clone)]
struct Span {
    duration_msec: f64,
    message: String,
    children: Vec<Span>,
}

/// A query tracer. All its methods are no-ops when it is disabled.
///
/// Every tracer must be finished with [`Tracer::done`] or [`Tracer::donef`]. Clones share the trace.
#[derive(Clone, Default)]
pub struct Tracer(Option<Arc<Node>>);

fn new_node(message: String) -> Arc<Node> {
    let state = Mutex::new(State { message, ..State::default() });
    Arc::new(Node { is_done: AtomicBool::new(false), start_nanos: clock::monotonic_nanos(), state, span: None })
}

impl Node {
    fn check_open(&self, what: &str) {
        if self.is_done.load(Ordering::Acquire) {
            panic!("BUG: {what} cannot be called after Donef({:?}) call", self.state.lock().message);
        }
    }

    fn finish(&self, suffix: Option<Arguments<'_>>) {
        if self.is_done.load(Ordering::Acquire) {
            panic!("BUG: Donef({:?}) already called", self.state.lock().message);
        }
        let mut s = self.state.lock();
        if let Some(suffix) = suffix {
            // Writing to a String cannot fail.
            let _ = write!(s.message, ": {suffix}");
        }
        s.done_nanos = clock::monotonic_nanos();
        self.is_done.store(true, Ordering::Release);
    }

    /// Returns the span and the end time of the node.
    fn to_span(&self, prev_nanos: i64) -> (Span, i64) {
        if let Some(span) = &self.span {
            return (span.clone(), prev_nanos);
        }
        let is_done = self.is_done.load(Ordering::Acquire);
        let s = self.state.lock();
        if !is_done {
            let message = format!("missing Tracer.Done() call for the trace with message={}", s.message);
            return (Span { duration_msec: 0.0, message, children: Vec::new() }, prev_nanos);
        }
        // Microsecond precision, in milliseconds.
        let msec = |from: i64, to: i64| ((to - from) / 1000) as f64 / 1000.0;
        if s.done_nanos == self.start_nanos {
            // A single-line trace.
            let duration_msec = msec(prev_nanos, self.start_nanos);
            return (Span { duration_msec, message: s.message.clone(), children: Vec::new() }, s.done_nanos);
        }
        let mut prev = self.start_nanos;
        let children = s
            .children
            .iter()
            .map(|child| {
                let (span, end) = child.to_span(prev);
                prev = end;
                span
            })
            .collect();
        let duration_msec = msec(self.start_nanos, s.done_nanos);
        (Span { duration_msec, message: s.message.clone(), children }, s.done_nanos)
    }
}

impl Tracer {
    /// Creates a tracer, which is disabled unless `enabled` is set.
    pub fn new(enabled: bool, message: Arguments<'_>) -> Self {
        if !enabled || *DENY_QUERY_TRACING.get() {
            return Self(None);
        }
        Self(Some(new_node(format!("{}: {message}", buildinfo::version()))))
    }

    pub fn enabled(&self) -> bool {
        self.0.is_some()
    }

    /// Adds a child tracer. Call from one thread, then pass the child to another if needed.
    pub fn new_child(&self, message: Arguments<'_>) -> Tracer {
        let Some(node) = &self.0 else { return Self(None) };
        node.check_open("NewChild()");
        let child = new_node(message.to_string());
        node.state.lock().children.push(Arc::clone(&child));
        Self(Some(child))
    }

    /// Returns a tracer which isn't registered as a child until [`Tracer::add_child`].
    pub fn new_orphan(&self, message: Arguments<'_>) -> Tracer {
        let Some(node) = &self.0 else { return Self(None) };
        node.check_open("NewOrphan()");
        Self(Some(new_node(message.to_string())))
    }

    pub fn add_child(&self, child: &Tracer) {
        let Some(node) = &self.0 else { return };
        node.check_open("AddChild()");
        if let Some(child) = &child.0 {
            node.state.lock().children.push(Arc::clone(child));
        }
    }

    pub fn done(&self) {
        if let Some(node) = &self.0 {
            node.finish(None);
        }
    }

    /// Appends the message and finishes the tracer.
    pub fn donef(&self, message: Arguments<'_>) {
        if let Some(node) = &self.0 {
            node.finish(Some(message));
        }
    }

    /// Adds a single-line message.
    pub fn printf(&self, message: Arguments<'_>) {
        let Some(node) = &self.0 else { return };
        node.check_open("Printf()");
        let child = new_node(message.to_string());
        child.state.lock().done_nanos = child.start_nanos;
        child.is_done.store(true, Ordering::Release);
        node.state.lock().children.push(child);
    }

    /// Adds a sub-trace encoded with [`Tracer::to_json`].
    pub fn add_json(&self, json: &[u8]) -> anyhow::Result<()> {
        let Some(node) = &self.0 else { return Ok(()) };
        if json.is_empty() {
            return Ok(());
        }
        let value: serde_json::Value =
            serde_json::from_slice(json).map_err(|e| anyhow::anyhow!("cannot unmarshal json trace: {e}"))?;
        if value.is_null() {
            return Ok(());
        }
        let span = Span::from_json(&value).ok_or_else(|| anyhow::anyhow!("cannot unmarshal json trace: not a span"))?;
        let child = Node { is_done: AtomicBool::new(true), start_nanos: 0, state: Mutex::default(), span: Some(span) };
        node.state.lock().children.push(Arc::new(child));
        Ok(())
    }

    /// The JSON form of the trace; empty if disabled. Unfinished children are reported as such.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        if let Some(node) = &self.0 {
            node.to_span(clock::monotonic_nanos()).0.write_json(&mut out);
        }
        out
    }
}

/// The indented plain text form of the trace; empty if disabled.
impl std::fmt::Display for Tracer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Some(node) => node.to_span(clock::monotonic_nanos()).0.write_plaintext(f, 0),
            None => Ok(()),
        }
    }
}

impl Span {
    fn from_json(v: &serde_json::Value) -> Option<Span> {
        let object = v.as_object()?;
        let duration_msec = match object.get("duration_msec") {
            Some(d) => d.as_f64()?,
            None => 0.0,
        };
        let message = match object.get("message") {
            Some(m) => m.as_str()?.to_owned(),
            None => String::new(),
        };
        let children = match object.get("children") {
            Some(serde_json::Value::Null) | None => Vec::new(),
            Some(c) => c.as_array()?.iter().map(Span::from_json).collect::<Option<_>>()?,
        };
        Some(Span { duration_msec, message, children })
    }

    /// Byte-compatible with Go's `json.Marshal`.
    fn write_json(&self, out: &mut String) {
        out.push_str("{\"duration_msec\":");
        let d = self.duration_msec;
        // Go switches to the exponent form below 1e-6 and from 1e21. Writing to a String cannot fail.
        let _ = if d != 0.0 && !(1e-6..1e21).contains(&d.abs()) {
            write!(out, "{}", crate::gofmt::format_g(d))
        } else {
            write!(out, "{d}")
        };
        out.push_str(",\"message\":");
        for c in serde_json::Value::from(self.message.as_str()).to_string().chars() {
            // Go also escapes the characters which matter in HTML.
            match c {
                '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => _ = write!(out, "\\u{:04x}", c as u32),
                c => out.push(c),
            }
        }
        if !self.children.is_empty() {
            out.push_str(",\"children\":[");
            for (i, child) in self.children.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                child.write_json(out);
            }
            out.push(']');
        }
        out.push('}');
    }

    fn write_plaintext(&self, out: &mut impl Write, indent: usize) -> std::fmt::Result {
        let prefix = format!("{}- ", "| ".repeat(indent));
        // Continuation lines are aligned with a `|` in place of the first `-`.
        let continuation = prefix.replacen('-', "|", 1);
        write!(out, "{prefix}{:.3}ms: ", self.duration_msec)?;
        for (i, line) in self.message.split('\n').enumerate() {
            if i == 0 {
                out.write_str(line)?;
            } else if !line.is_empty() {
                write!(out, "\n{continuation}{line}")?;
            }
        }
        out.write_char('\n')?;
        self.children.iter().try_for_each(|c| c.write_plaintext(out, indent + 1))
    }
}

#[cfg(test)]
mod tests;
