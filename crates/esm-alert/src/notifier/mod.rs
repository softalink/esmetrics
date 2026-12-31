//! `app/vmalert/notifier`: sends alerts to Alertmanagers.
mod alert;
mod alertmanager;
mod blackhole;
mod config;
mod config_watcher;
#[doc(hidden)]
pub mod faker;
mod flags;
mod init;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::Result;
use esm_util::contextutil::Context;

use crate::datasource::Label;

pub use alert::{Alert, AlertState, AlertTplData, exec_template, validate_templates};
pub use alertmanager::{AlertManager, AlertUrlGenerator};
pub use init::{
    Target, TargetType, alert_url, get_targets, init, init_alert_url_generator, init_secret_flags, reload, send,
};

/// The headers of a group for notifications.
pub type Headers = BTreeMap<String, String>;

/// Sends alerts somewhere.
pub trait Notifier: Send + Sync {
    /// Sends the alerts, whose relabeled labels are in `labels`. Returns early once the context is canceled.
    fn send(&self, ctx: &Context, alerts: &[Alert], labels: &[Vec<Label>], headers: &Headers) -> Result<()>;

    /// Where the alerts are sent, without credentials.
    fn addr(&self) -> String;

    /// The error of the last attempt; empty if it succeeded.
    fn last_error(&self) -> String;

    /// Unregisters the metrics.
    fn close(&self);

    /// The relabeling of an Alertmanager. For tests.
    #[doc(hidden)]
    fn relabel_configs(&self) -> String {
        String::new()
    }
}

/// The notifiers in use.
type Notifiers = Vec<Arc<dyn Notifier>>;
