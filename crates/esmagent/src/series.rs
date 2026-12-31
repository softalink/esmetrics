//! Series whose labels differ from the received ones.
use esm_protocol::prompb::{Label, Sample, TimeSeries};

/// Series with their labels in one array. The samples, and the unchanged labels, are borrowed.
#[derive(Default)]
pub struct SeriesBuf<'a> {
    pub labels: Vec<Label<'a>>,
    /// The end of the labels of each series in `labels`, and its samples.
    series: Vec<(usize, &'a [Sample])>,
}

impl<'a> SeriesBuf<'a> {
    /// A buffer with the capacity for `tss` and `extra_labels` more labels per series.
    pub fn for_series(tss: &[TimeSeries<'_, '_>], extra_labels: usize) -> Self {
        let labels: usize = tss.iter().map(|ts| ts.labels.len() + extra_labels).sum();
        Self { labels: Vec::with_capacity(labels), series: Vec::with_capacity(tss.len()) }
    }

    /// Makes a series of the labels added since the previous one.
    pub fn finish_series(&mut self, samples: &'a [Sample]) {
        self.series.push((self.labels.len(), samples));
    }

    /// The labels added since the last call of [`SeriesBuf::finish_series`].
    pub fn pending_labels(&mut self) -> &mut [Label<'a>] {
        let start = self.series.last().map_or(0, |s| s.0);
        &mut self.labels[start..]
    }

    pub fn timeseries(&self) -> Vec<TimeSeries<'_, 'a>> {
        let mut start = 0;
        let next = |&(end, samples): &(usize, &'a [Sample])| {
            let labels = &self.labels[start..end];
            start = end;
            TimeSeries { labels, samples }
        };
        self.series.iter().map(next).collect()
    }
}

/// Copies labels without copying their strings.
pub fn borrow_labels<'a>(labels: &'a [Label<'_>]) -> impl Iterator<Item = Label<'a>> {
    labels.iter().map(|l| Label::new(&l.name, &l.value))
}

/// The number of samples in `tss`.
pub fn get_rows_count(tss: &[TimeSeries<'_, '_>]) -> usize {
    tss.iter().map(|ts| ts.samples.len()).sum()
}
