//! A notifier which keeps the alerts, for tests.
use std::sync::Arc;

use anyhow::Result;
use esm_util::contextutil::Context;
use parking_lot::Mutex;

use super::init::{ActiveNotifiers, swap_active_notifiers};
use super::{Alert, Headers, Notifier};
use crate::datasource::Label;

#[derive(Default)]
struct State {
    alerts: Vec<Alert>,
    /// The number of all the received alerts.
    counter: usize,
}

#[derive(Default)]
pub struct FakeNotifier(Mutex<State>);

/// Restores the active notifiers on drop.
pub struct Restore(Option<ActiveNotifiers>);

impl Drop for Restore {
    fn drop(&mut self) {
        swap_active_notifiers(self.0.take());
    }
}

/// Makes a [`FakeNotifier`] the only active one until the second result is dropped.
pub fn init_fake_notifier() -> (Arc<FakeNotifier>, Restore) {
    let notifier = Arc::new(FakeNotifier::default());
    let active = ActiveNotifiers::Static(vec![Arc::clone(&notifier) as Arc<dyn Notifier>]);
    (notifier, Restore(swap_active_notifiers(Some(active))))
}

impl FakeNotifier {
    pub fn counter(&self) -> usize {
        self.0.lock().counter
    }

    /// The alerts received last.
    pub fn alerts(&self) -> Vec<Alert> {
        self.0.lock().alerts.clone()
    }
}

impl Notifier for FakeNotifier {
    fn send(&self, _ctx: &Context, alerts: &[Alert], _labels: &[Vec<Label>], _headers: &Headers) -> Result<()> {
        let mut state = self.0.lock();
        state.counter += alerts.len();
        state.alerts = alerts.to_vec();
        Ok(())
    }

    fn addr(&self) -> String {
        String::new()
    }

    fn last_error(&self) -> String {
        String::new()
    }

    fn close(&self) {}
}
