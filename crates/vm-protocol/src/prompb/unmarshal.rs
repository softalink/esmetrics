use anyhow::{Context, Result, anyhow, bail};

use super::histogram::unmarshal_histogram;
use super::{Label, MetricMetadata, MetricType, Sample, SeriesRec, WriteRequest};
use crate::protobuf::{Field, next_field};

const NEXT_FIELD: &str = "cannot read the next field";

fn data<'a>(f: &Field<'a>, what: &str) -> Result<&'a [u8]> {
    f.bytes().ok_or_else(|| anyhow!("cannot read {what}"))
}

pub(super) fn get<T>(v: Option<T>, what: &str) -> Result<T> {
    v.ok_or_else(|| anyhow!("cannot read {what}"))
}

impl<'a> WriteRequest<'a> {
    /// Replaces the request with the protobuf message in `src`, which it borrows.
    pub fn unmarshal_protobuf(&mut self, mut src: &'a [u8]) -> Result<()> {
        self.reset();
        while !src.is_empty() {
            let f = next_field(&mut src).context(NEXT_FIELD)?;
            match f.num {
                1 => self.unmarshal_time_series(data(&f, "timeseries data")?).context("cannot unmarshal timeseries")?,
                3 => {
                    let md = unmarshal_metadata(data(&f, "metricMetadata data")?)
                        .context("cannot unmarshal metricMetadata")?;
                    self.metadata.push(md);
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn unmarshal_time_series(&mut self, mut src: &'a [u8]) -> Result<()> {
        let labels_start = self.labels.len();
        let samples_start = self.samples.len();
        let mut histograms = Vec::new();
        while !src.is_empty() {
            let f = next_field(&mut src).context(NEXT_FIELD)?;
            match f.num {
                1 => {
                    let label = unmarshal_label(data(&f, "label data")?).context("cannot unmarshal label")?;
                    self.labels.push(label);
                }
                2 => {
                    let sample = unmarshal_sample(data(&f, "sample data")?).context("cannot unmarshal sample")?;
                    self.samples.push(sample);
                }
                4 => histograms.push(data(&f, "native histogram data")?),
                _ => {}
            }
        }
        let has_samples = self.samples.len() > samples_start;
        if has_samples && !histograms.is_empty() {
            bail!("cannot have both samples and native histograms in the same TimeSeries");
        }
        let labels = (labels_start as u32, self.labels.len() as u32);
        if has_samples {
            self.series.push(SeriesRec { labels, samples: (samples_start as u32, self.samples.len() as u32) });
            return Ok(());
        }
        for h in histograms {
            unmarshal_histogram(self, h, labels).context("failed to unmarshal native histogram")?;
        }
        Ok(())
    }
}

#[inline]
fn unmarshal_label(mut src: &[u8]) -> Result<Label<'_>> {
    let mut label = Label::default();
    while !src.is_empty() {
        let f = next_field(&mut src).context(NEXT_FIELD)?;
        match f.num {
            1 => label.name = data(&f, "label name")?.into(),
            2 => label.value = data(&f, "label value")?.into(),
            _ => {}
        }
    }
    Ok(label)
}

#[inline]
fn unmarshal_sample(mut src: &[u8]) -> Result<Sample> {
    let mut sample = Sample::default();
    while !src.is_empty() {
        let f = next_field(&mut src).context(NEXT_FIELD)?;
        match f.num {
            1 => sample.value = get(f.double(), "sample value")?,
            2 => sample.timestamp = get(f.int64(), "sample timestamp")?,
            _ => {}
        }
    }
    Ok(sample)
}

fn unmarshal_metadata(mut src: &[u8]) -> Result<MetricMetadata<'_>> {
    let mut md = MetricMetadata::default();
    while !src.is_empty() {
        let f = next_field(&mut src).context(NEXT_FIELD)?;
        match f.num {
            1 => md.metric_type = MetricType(get(f.uint32(), "metric type")?),
            2 => md.metric_family_name = data(&f, "metric family name")?.into(),
            4 => md.help = data(&f, "help")?.into(),
            5 => md.unit = data(&f, "unit")?.into(),
            11 => md.account_id = get(f.uint32(), "AccountID")?,
            12 => md.project_id = get(f.uint32(), "ProjectID")?,
            _ => {}
        }
    }
    Ok(md)
}
