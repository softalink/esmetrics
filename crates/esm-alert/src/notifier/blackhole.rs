//! The notifier of `-notifier.blackhole`.
use anyhow::Result;
use esm_util::contextutil::Context;

use super::alertmanager::NotifierMetrics;
use super::{Alert, Headers, Notifier};
use crate::datasource::Label;

const ADDRESS: &str = "blackhole";

/// Only counts the alerts.
pub(super) struct BlackHoleNotifier {
    pub metrics: NotifierMetrics,
}

impl BlackHoleNotifier {
    pub fn new() -> Self {
        Self { metrics: NotifierMetrics::new(ADDRESS) }
    }
}

impl Notifier for BlackHoleNotifier {
    fn send(&self, _ctx: &Context, alerts: &[Alert], _labels: &[Vec<Label>], _headers: &Headers) -> Result<()> {
        self.metrics.alerts_sent.add(alerts.len() as u64);
        Ok(())
    }

    fn addr(&self) -> String {
        ADDRESS.to_owned()
    }

    fn last_error(&self) -> String {
        String::new()
    }

    fn close(&self) {
        self.metrics.close();
    }
}
