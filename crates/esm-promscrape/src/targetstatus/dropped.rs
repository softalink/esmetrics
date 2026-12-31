//! The targets which weren't scraped, for debugging the relabeling.
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use esm_protocol::promrelabel::ParsedConfigs;
use parking_lot::Mutex;

use super::CompressedLabels;
use crate::flags::MAX_DROPPED_TARGETS;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum DropReason {
    Relabeling,
    MissingScrapeUrl,
    /// A target with the same labels exists.
    Duplicate,
    /// <https://docs.victoriametrics.com/victoriametrics/vmagent/#scraping-big-number-of-targets>
    Sharding,
}

impl DropReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            DropReason::Relabeling => "relabeling",
            DropReason::MissingScrapeUrl => "missing scrape URL",
            DropReason::Duplicate => "duplicate",
            DropReason::Sharding => "sharding",
        }
    }
}

#[derive(Clone)]
pub(crate) struct DroppedTarget {
    pub original_labels: Arc<CompressedLabels>,
    pub relabel_configs: Arc<ParsedConfigs>,
    pub drop_reason: DropReason,
    pub cluster_member_nums: Vec<i64>,
}

#[derive(Default)]
struct Inner {
    /// By the hash of the original labels.
    targets: HashMap<u64, DroppedTarget>,
    /// The number of distinct targets ever registered.
    total: usize,
}

#[derive(Default)]
pub(crate) struct DroppedTargets {
    inner: Mutex<Inner>,
}

static DROPPED: LazyLock<DroppedTargets> = LazyLock::new(DroppedTargets::default);

pub(crate) fn dropped_targets() -> &'static DroppedTargets {
    &DROPPED
}

impl DroppedTargets {
    /// Does nothing without labels, as with `-promscrape.dropOriginalLabels`.
    pub(crate) fn register(
        &self,
        original_labels: Option<Arc<CompressedLabels>>,
        relabel_configs: &Arc<ParsedConfigs>,
        drop_reason: DropReason,
        cluster_member_nums: Vec<i64>,
    ) {
        let Some(original_labels) = original_labels else { return };
        // Hash collisions are preferred to comparing the labels.
        let key = original_labels.hash_key;
        let target = DroppedTarget {
            original_labels,
            relabel_configs: Arc::clone(relabel_configs),
            drop_reason,
            cluster_member_nums,
        };
        let max = (*MAX_DROPPED_TARGETS.get()).max(0) as usize;
        let mut inner = self.inner.lock();
        if inner.targets.insert(key, target).is_none() {
            inner.total += 1;
        }
        while inner.targets.len() > max {
            let Some(&k) = inner.targets.keys().next() else { break };
            inner.targets.remove(&k);
        }
    }

    pub(crate) fn total_targets(&self) -> usize {
        self.inner.lock().total
    }

    /// The targets sorted by `__address__`, so that they keep their order between calls.
    pub(crate) fn list(&self) -> Vec<DroppedTarget> {
        let mut list: Vec<DroppedTarget> = self.inner.lock().targets.values().cloned().collect();
        list.sort_by(|a, b| a.original_labels.address.cmp(&b.original_labels.address));
        list
    }

    pub(crate) fn find(&self, target_id: &str) -> Option<DroppedTarget> {
        let inner = self.inner.lock();
        inner.targets.values().find(|t| t.original_labels.target_id == target_id).cloned()
    }

    pub(crate) fn write_json(&self, out: &mut String) {
        out.push('[');
        for (i, t) in self.list().iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"discoveredLabels\":");
            out.push_str(&t.original_labels.json());
            out.push('}');
        }
        out.push(']');
    }
}
