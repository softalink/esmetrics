mod main_test;
mod manager_test;
mod replay_test;
mod web_test;

use std::collections::BTreeMap;
use std::sync::Arc;

use esm_gotemplate::time::Duration;
use esm_runtime::flagutil::{ArrayString, FlagValue};
use esm_util::contextutil::Context;
use parking_lot::MutexGuard;

use super::manager::Manager;
use super::*;
use crate::config::{Group as GroupConfig, Rule as RuleConfig, parse};
use crate::datasource::faker::FakeQuerier;
use crate::datasource::{Label, Metric, QuerierBuilder};
use crate::notifier::faker::init_fake_notifier;
use crate::remotewrite::RemoteWriter;
use crate::rule::{Group, Rule, skip_rand_sleep_on_group_start};

/// Serialises the tests which depend on flags, the notifiers or the skipped sleep.
fn lock_globals() -> MutexGuard<'static, ()> {
    let lock = crate::testutil::lock_globals();
    // Rand sleep is needed only in prod code.
    skip_rand_sleep_on_group_start(true);
    lock
}

fn array(items: &[&str]) -> ArrayString {
    let mut a = ArrayString::default();
    items.iter().for_each(|s| a.set(&format!("{s:?}")).unwrap());
    a
}

fn strings(items: &[(&str, &str)]) -> BTreeMap<String, String> {
    items.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

fn alert(name: &str, expr: &str) -> RuleConfig {
    RuleConfig { alert: name.to_owned(), expr: expr.to_owned(), ..RuleConfig::default() }
}

fn record(name: &str, expr: &str) -> RuleConfig {
    RuleConfig { record: name.to_owned(), expr: expr.to_owned(), ..RuleConfig::default() }
}

fn group(name: &str, rules: Vec<RuleConfig>) -> GroupConfig {
    GroupConfig { name: name.to_owned(), rules, ..GroupConfig::default() }
}

fn new_manager(rw: Option<Arc<dyn RemoteWriter>>) -> Manager {
    Manager::new(Arc::new(FakeQuerier::default()), rw, None, BTreeMap::new())
}
