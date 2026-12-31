//! Building and pushing the output series of a flush.
use std::borrow::Cow;

use esm_protocol::prompb::{Label, Sample, TimeSeries};
use esm_protocol::promrelabel::ParsedConfigs;
use esm_runtime::metrics::Counter;

use super::PushFunc;
use super::cleanup::LC;

/// The max number of series passed to one push, to limit memory usage.
const BATCH: usize = 10_000;

pub(super) struct FlushCtx<'a> {
    pub flush_timestamp: i64,
    pub is_green: bool,
    pub is_last: bool,
    /// `None` just resets the state.
    push_func: Option<&'a PushFunc>,
    /// Added to metric names; `None` with `keep_metric_names`.
    suffix: Option<&'a str>,
    output_relabeling: Option<&'a ParsedConfigs>,
    output_samples: &'a Counter,
    labels: Vec<Label<'static>>,
    /// The end of the labels of every series; each has one sample.
    ends: Vec<usize>,
    samples: Vec<Sample>,
}

impl<'a> FlushCtx<'a> {
    pub fn new(
        flush_timestamp: i64,
        push_func: Option<&'a PushFunc>,
        suffix: Option<&'a str>,
        output_relabeling: Option<&'a ParsedConfigs>,
        output_samples: &'a Counter,
    ) -> Self {
        Self {
            flush_timestamp,
            is_green: false,
            is_last: false,
            push_func,
            suffix,
            output_relabeling,
            output_samples,
            labels: Vec::new(),
            ends: Vec::new(),
            samples: Vec::new(),
        }
    }

    fn append_labels(&mut self, key: &[u8], output: &str) {
        let start = self.labels.len();
        LC.decompress(&mut self.labels, key);
        let Some(suffix) = self.suffix else { return };
        match self.labels[start..].iter_mut().find(|l| *l.name == *b"__name__") {
            Some(l) => {
                let value = l.value.to_mut();
                value.extend_from_slice(suffix.as_bytes());
                value.extend_from_slice(output.as_bytes());
            }
            None => self.labels.push(Label {
                name: Cow::Borrowed(b"__name__"),
                value: Cow::Owned([suffix.as_bytes(), output.as_bytes()].concat()),
            }),
        }
    }

    fn finish_series(&mut self, value: f64) {
        self.ends.push(self.labels.len());
        self.samples.push(Sample { value, timestamp: self.flush_timestamp });
    }

    pub fn append_series(&mut self, key: &[u8], output: &str, value: f64) {
        self.append_labels(key, output);
        self.finish_series(value);
    }

    pub fn append_series_with_label(&mut self, key: &[u8], output: &str, value: f64, name: &str, label: &str) {
        self.append_labels(key, output);
        self.labels.push(Label::owned(name, label));
        self.finish_series(value);
    }

    pub fn flush_full_batch(&mut self) {
        if self.ends.len() >= BATCH {
            self.flush_series();
        }
    }

    /// Applies the output relabeling to the collected series and pushes them.
    pub fn flush_series(&mut self) {
        if !self.ends.is_empty() {
            self.push_series();
        }
        self.labels.clear();
        self.ends.clear();
        self.samples.clear();
    }

    fn push_series(&self) {
        let ranges = || std::iter::once(0).chain(self.ends.iter().copied()).zip(self.ends.iter().copied());
        let relabeled: Vec<Label>;
        let tss: Vec<TimeSeries> = match self.output_relabeling {
            None => ranges()
                .zip(self.samples.chunks(1))
                .map(|((start, end), samples)| TimeSeries { labels: &self.labels[start..end], samples })
                .collect(),
            Some(relabeling) => {
                let mut dst: Vec<Label> = Vec::with_capacity(self.labels.len());
                let mut kept = Vec::with_capacity(self.ends.len());
                for ((start, end), samples) in ranges().zip(self.samples.chunks(1)) {
                    let offset = dst.len();
                    dst.extend(self.labels[start..end].iter().map(|l| Label::new(&l.name, &l.value)));
                    relabeling.apply(&mut dst, offset);
                    if dst.len() > offset {
                        kept.push((offset, dst.len(), samples));
                    }
                }
                relabeled = dst;
                kept.into_iter()
                    .map(|(start, end, samples)| TimeSeries { labels: &relabeled[start..end], samples })
                    .collect()
            }
        };
        if let Some(push) = self.push_func {
            push(&tss);
            self.output_samples.add(tss.len() as u64);
        }
    }
}
