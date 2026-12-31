//! The groups which are running.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{Result, anyhow, bail};
use esm_gotemplate::time::Duration;
use esm_runtime::gofmt::Quoted;
use esm_util::contextutil::Context;
use parking_lot::{Mutex, RwLock};

use super::flags::EVALUATION_INTERVAL;
use crate::config;
use crate::datasource::QuerierBuilder;
use crate::notifier;
use crate::remotewrite::RemoteWriter;
use crate::rule::{ApiAlert, ApiGroup, ApiRule, Group, TYPE_ALERTING};

pub(super) type Groups = BTreeMap<u64, Arc<Group>>;

pub struct Manager {
    querier_builder: Arc<dyn QuerierBuilder>,
    rw: Option<Arc<dyn RemoteWriter>>,
    /// For restoring the state of alerts.
    rr: Option<Arc<dyn QuerierBuilder>>,
    /// The external labels.
    labels: BTreeMap<String, String>,
    state: RwLock<State>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

#[derive(Default)]
struct State {
    groups: Groups,
    /// Set by [`Manager::close`], so that no groups start once it waits for them.
    is_closed: bool,
}

pub(super) fn evaluation_interval() -> Duration {
    Duration(i64::try_from(EVALUATION_INTERVAL.get().as_nanos()).unwrap_or(i64::MAX))
}

impl Manager {
    pub fn new(
        querier_builder: Arc<dyn QuerierBuilder>,
        rw: Option<Arc<dyn RemoteWriter>>,
        rr: Option<Arc<dyn QuerierBuilder>>,
        labels: BTreeMap<String, String>,
    ) -> Manager {
        Manager { querier_builder, rw, rr, labels, state: RwLock::default(), threads: Mutex::default() }
    }

    /// The groups by ID.
    pub(super) fn groups(&self) -> Groups {
        self.state.read().groups.clone()
    }

    #[cfg(test)]
    pub(super) fn add_group(&self, group: Arc<Group>) {
        self.state.write().groups.insert(group.id(), group);
    }

    pub(super) fn group_api(&self, group_id: u64) -> Result<ApiGroup> {
        let group = self.state.read().groups.get(&group_id).cloned();
        Ok(group.ok_or_else(|| anyhow!("can't find group with id {group_id}"))?.to_api())
    }

    pub(super) fn rule_api(&self, group_id: u64, rule_id: u64) -> Result<ApiRule> {
        let group = self.group_api(group_id)?;
        let id = rule_id.to_string();
        let rule = group.rules.into_iter().find(|r| r.id == id);
        rule.ok_or_else(|| anyhow!("can't find rule with id {rule_id} in group {}", Quoted(&group.name)))
    }

    pub(super) fn alert_api(&self, group_id: u64, alert_id: u64) -> Result<ApiAlert> {
        let group = self.group_api(group_id)?;
        let id = alert_id.to_string();
        let rules = group.rules.into_iter().filter(|r| r.kind == TYPE_ALERTING);
        let alert = rules.flat_map(|r| r.alerts).find(|a| a.id == id);
        alert.ok_or_else(|| anyhow!("can't find alert with id {alert_id} in group {}", Quoted(&group.name)))
    }

    /// Starts the groups, and restores the state of their alerts.
    pub fn start(&self, ctx: &Context, groups: &[config::Group]) -> Result<()> {
        self.update(ctx, groups, true)
    }

    /// Waits for the groups, whose context has to be canceled, and closes the remote write client.
    pub fn close(&self) -> Result<()> {
        // A concurrent reload must not start groups, which could write to the closed client.
        self.state.write().is_closed = true;
        // The groups may still write the results of the last evaluation.
        let threads = std::mem::take(&mut *self.threads.lock());
        for thread in threads {
            let _ = thread.join();
        }
        self.rw.as_ref().map_or(Ok(()), |rw| rw.close())
    }

    fn start_group(&self, ctx: &Context, group: &Arc<Group>, restore: bool) {
        group.init();
        let rr = self.rr.clone().filter(|_| restore);
        let (group, ctx, rw) = (Arc::clone(group), ctx.clone(), self.rw.clone());
        let mut threads = self.threads.lock();
        threads.retain(|t| !t.is_finished());
        threads.push(std::thread::spawn(move || group.start(&ctx, rw, rr)));
    }

    /// Makes the running groups those of the config.
    pub(super) fn update(&self, ctx: &Context, groups: &[config::Group], restore: bool) -> Result<()> {
        let rules = || groups.iter().flat_map(|g| &g.rules);
        if self.rw.is_none() && rules().any(|r| !r.record.is_empty()) {
            bail!("config contains recording rules but `-remoteWrite.url` isn't set");
        }
        if rules().any(|r| !r.alert.is_empty()) && notifier::get_targets().is_none() {
            bail!(
                "config contains alerting rules but neither `-notifier.url` nor `-notifier.config` nor `-notifier.blackhole` aren't set"
            );
        }
        let new_group = |cfg| {
            let group = Group::new(cfg, &*self.querier_builder, evaluation_interval(), &self.labels);
            (group.id(), group)
        };
        let mut new_groups: Groups = groups.iter().map(new_group).collect();
        let mut changed = Vec::new();
        {
            let mut state = self.state.write();
            if state.is_closed {
                bail!("cannot update groups: manager is closed");
            }
            state.groups.retain(|id, old| {
                let Some(new) = new_groups.remove(id) else {
                    old.close();
                    return false;
                };
                if old.checksum() != new.checksum() {
                    changed.push((Arc::clone(old), new));
                }
                true
            });
            for (id, group) in new_groups {
                self.start_group(ctx, &group, restore);
                state.groups.insert(id, group);
            }
        }
        std::thread::scope(|s| {
            for (old, new) in changed {
                s.spawn(move || {
                    // The interruption makes the group notice the update soon. It goes first, since the update
                    // starts a new evaluation context.
                    old.interrupt_eval();
                    old.update_with(new);
                });
            }
        });
        Ok(())
    }
}
