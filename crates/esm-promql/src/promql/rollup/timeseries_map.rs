//! The extra series produced by `histogram_over_time` and friends.
use std::collections::HashMap;
use std::sync::Arc;

use esm_runtime::metrics::Histogram;

use crate::promql::timeseries::Timeseries;
use crate::storage::MetricName;

/// Series keyed by a label value, filled by a rollup function.
pub struct TimeseriesMap {
    origin: Timeseries,
    pub(super) h: Histogram,
    series: Vec<Timeseries>,
    index: HashMap<String, usize>,
}

impl TimeseriesMap {
    /// Returns `None` unless `func_name` produces multiple series.
    pub fn new(
        func_name: &str,
        keep_metric_names: bool,
        shared_timestamps: &Arc<[i64]>,
        mn_src: &MetricName,
    ) -> Option<Self> {
        // This is called for every series, so it doesn't allocate for the other functions.
        let func_name = ["histogram_over_time", "quantiles_over_time", "count_values_over_time"]
            .into_iter()
            .find(|f| f.eq_ignore_ascii_case(func_name))?;
        let mut origin = Timeseries {
            metric_name: mn_src.clone(),
            values: vec![f64::NAN; shared_timestamps.len()],
            timestamps: shared_timestamps.clone(),
        };
        if !keep_metric_names && !super::ROLLUP_FUNCS_KEEP_METRIC_NAME.contains(&func_name) {
            origin.metric_name.reset_metric_group();
        }
        Some(Self { origin, h: Histogram::new(), series: Vec::new(), index: HashMap::new() })
    }

    /// Moves the collected series to `dst`.
    pub fn append_timeseries_to(self, dst: &mut Vec<Timeseries>) {
        dst.extend(self.series);
    }

    /// Returns the series with the given label value, creating it if needed.
    pub fn get_or_create_timeseries(&mut self, label_name: &[u8], label_value: &str) -> &mut Timeseries {
        let idx = match self.index.get(label_value) {
            Some(&idx) => idx,
            None => {
                let mut ts = self.origin.clone();
                ts.metric_name.remove_tag(label_name);
                ts.metric_name.add_tag(label_name, label_value);
                self.series.push(ts);
                self.index.insert(label_value.to_owned(), self.series.len() - 1);
                self.series.len() - 1
            }
        };
        &mut self.series[idx]
    }
}
