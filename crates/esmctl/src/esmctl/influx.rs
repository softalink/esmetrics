//! The mode `influx`.
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use esm_backup::Context;
use esm_runtime::counter;

use super::utils::{Workers, close_importer, prompt};
use crate::influx::{Client, Series};
use crate::vm::{Importer, LabelPair, TimeSeries};
use crate::{barpool, logf};

counter!(SERIES_TOTAL, "vmctl_influx_migration_series_total");
counter!(SERIES_PROCESSED, "vmctl_influx_migration_series_processed");
counter!(ERRORS_TOTAL, "vmctl_influx_migration_errors_total");

const DB_LABEL: &str = "db";
const NAME_LABEL: &str = "__name__";
const VALUE_FIELD: &str = "value";

pub struct InfluxProcessor {
    pub client: Client,
    pub importer: Arc<Importer>,
    pub concurrency: i64,
    pub separator: String,
    pub skip_db_label: bool,
    pub prom_mode: bool,
    pub is_verbose: bool,
}

impl InfluxProcessor {
    pub fn run(self, ctx: &Context) -> Result<()> {
        let series = self.client.explore().context("explore query failed")?;
        if series.is_empty() {
            bail!("found no timeseries to import");
        }
        if !prompt(ctx, &format!("Found {} timeseries to import. Continue?", series.len()))? {
            return Ok(());
        }
        SERIES_TOTAL.add(series.len() as u64);
        let bar = barpool::add_with_title("Processing series", series.len());
        let running = barpool::start()?;
        self.importer.reset_stats();

        let (importer, is_verbose) = (Arc::clone(&self.importer), self.is_verbose);
        let concurrency = self.concurrency.max(1) as usize;
        let workers = Workers::start(concurrency, 0, move |_, s: Series| {
            self.process(&s).map_err(|e| {
                ERRORS_TOTAL.inc();
                e.context(format!("request failed for {:?}.{:?}", s.measurement, s.field))
            })?;
            SERIES_PROCESSED.inc();
            bar.increment();
            Ok(())
        })?;
        // any error breaks the import
        for s in series {
            workers
                .send(s, None, Some(&importer))
                .map_err(|stop| stop.into_error("influx error", is_verbose, &ERRORS_TOTAL))?;
        }
        let result = workers.finish().context("import process failed");
        close_importer(&importer, is_verbose, || ERRORS_TOTAL.inc())?;
        result?;
        drop(running);

        logf!("Import finished!");
        logf!("{}", importer.stats());
        Ok(())
    }

    /// Returns the name and the labels of the imported series.
    fn convert_labels(&self, s: &Series) -> (String, Vec<LabelPair>) {
        let mut name = match s.measurement.as_str() {
            "" => s.field.clone(),
            measurement => format!("{measurement}{}{}", self.separator, s.field),
        };
        if self.prom_mode && s.field == VALUE_FIELD {
            let label = s.label_pairs.iter().rfind(|p| p.name == NAME_LABEL);
            name = label.map_or(name, |p| p.value.clone());
        }
        let labels = s.label_pairs.iter().map(|p| LabelPair { name: p.name.clone(), value: p.value.clone() });
        let mut labels: Vec<LabelPair> = labels.collect();
        if !self.skip_db_label && !labels.iter().any(|l| l.name == DB_LABEL) {
            labels.push(LabelPair { name: DB_LABEL.to_owned(), value: self.client.database().to_owned() });
        }
        (name, labels)
    }

    fn process(&self, s: &Series) -> Result<()> {
        let mut response = self.client.fetch_data_points(s).context("failed to fetch datapoints")?;
        let (name, label_pairs) = self.convert_labels(s);
        while let Some((timestamps, values)) = response.next()? {
            // skip empty results
            if !timestamps.is_empty() {
                let (name, label_pairs) = (name.clone(), label_pairs.clone());
                self.importer.input(TimeSeries { name, label_pairs, timestamps, values })?;
            }
        }
        Ok(())
    }
}
