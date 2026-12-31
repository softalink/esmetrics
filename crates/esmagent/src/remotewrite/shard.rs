//! Sharding of series among the remote storage systems, for `-remoteWrite.shardByURL`.
use esm_protocol::prompb::{Label, TimeSeries};
use esm_util::consistenthash::ConsistentHash;
use xxhash_rust::xxh64::Xxh64;

/// Chooses the remote storage systems for a series.
pub(super) struct Sharder {
    hash: ConsistentHash,
    /// The number of the remote storage systems.
    nodes_count: usize,
    /// The labels to use; empty means all of them.
    labels: Vec<String>,
    /// The labels to ignore. Only one of the lists can be set.
    ignore_labels: Vec<String>,
    /// How many remote storage systems get a copy of a series.
    pub replicas: usize,
}

/// Returns the positions in `all` of the healthy nodes, and of the others. `healthy` has the order of `all`.
fn calculate_healthy_idx(all: &[usize], healthy: &[usize]) -> (Vec<usize>, Vec<usize>) {
    let mut healthy = healthy.iter().peekable();
    (0..all.len()).partition(|&i| healthy.next_if(|&&idx| idx == all[i]).is_some())
}

impl Sharder {
    pub fn new(nodes: &[String], labels: Vec<String>, ignore_labels: Vec<String>, replicas: usize) -> Self {
        Self { hash: ConsistentHash::new(nodes, 0), nodes_count: nodes.len(), labels, ignore_labels, replicas }
    }

    fn labels_hash(&self, labels: &[Label<'_>]) -> u64 {
        let contains = |names: &[String], label: &Label<'_>| names.iter().any(|n| n.as_bytes() == &*label.name);
        if !self.labels.is_empty() {
            get_labels_hash_for_shard(labels.iter().filter(|l| contains(&self.labels, l)))
        } else if !self.ignore_labels.is_empty() {
            get_labels_hash_for_shard(labels.iter().filter(|l| !contains(&self.ignore_labels, l)))
        } else {
            get_labels_hash_for_shard(labels)
        }
    }

    /// Distributes `tss` among the nodes with the indexes `healthy`, which are sorted. Returns the
    /// series for each of them.
    pub fn shard<'r, 'a>(&self, tss: &[TimeSeries<'r, 'a>], healthy: &[usize]) -> Vec<Vec<TimeSeries<'r, 'a>>> {
        let mut shards = vec![Vec::new(); healthy.len()];
        if healthy.is_empty() {
            return shards;
        }
        let all: Vec<usize> = (0..self.nodes_count).collect();
        let (healthy_idx, unhealthy_idx) = calculate_healthy_idx(&all, healthy);
        let mut shard_by_node = vec![0; self.nodes_count];
        for (shard, &node) in healthy_idx.iter().enumerate() {
            shard_by_node[node] = shard;
        }
        for ts in tss {
            let node = self.hash.get_node_idx(self.labels_hash(ts.labels), &unhealthy_idx);
            for i in 0..self.replicas.max(1) {
                shards[(shard_by_node[node] + i) % healthy.len()].push(*ts);
            }
        }
        shards
    }
}

/// Unlike [`get_labels_hash`] this has no `=` between the name and the value. A change would
/// distribute all the series anew.
fn get_labels_hash_for_shard<'l, 'a: 'l>(labels: impl IntoIterator<Item = &'l Label<'a>>) -> u64 {
    let mut d = Xxh64::new(0);
    for label in labels {
        d.update(&label.name);
        d.update(&label.value);
    }
    d.digest()
}

pub(super) fn get_labels_hash(labels: &[Label<'_>]) -> u64 {
    let mut d = Xxh64::new(0);
    for label in labels {
        d.update(&label.name);
        d.update(b"=");
        d.update(&label.value);
    }
    d.digest()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use esm_protocol::prompb::Sample;

    use super::*;

    #[test]
    fn get_labels_hash_distribution() {
        let f = |buckets_count: usize| {
            // Distribute items_count hashes returned by get_labels_hash() across buckets_count buckets.
            let items_count = 10_000 * buckets_count;
            let mut m = vec![0usize; buckets_count];
            for i in 0..items_count {
                let mut labels = vec![Label::owned("__name__", format!("some_name_{i}"))];
                labels.extend((0..10).map(|j| Label::owned(format!("label_{j}"), format!("value_{i}_{j}"))));
                m[(get_labels_hash(&labels) % buckets_count as u64) as usize] += 1;
            }
            // Verify that the distribution is even
            let expected_items_per_bucket = (items_count / buckets_count) as f64;
            let allowed_deviation = (expected_items_per_bucket * 0.04).round();
            for n in m {
                let deviation = (expected_items_per_bucket - n as f64).abs();
                assert!(deviation <= allowed_deviation, "unexpected items for {buckets_count} buckets: {n}");
            }
        };
        f(2);
        f(3);
        f(4);
        f(5);
        f(10);
    }

    #[test]
    fn shard_amount_remote_write_ctx() {
        // 1. distribute 100000 series to n nodes.
        // 2. remove the last node from healthy list.
        // 3. distribute the same 10000 series to (n-1) node again.
        // 4. check active time series change rate:
        // change rate must < (3/total nodes). e.g. +30% if 10 you have 10 nodes.
        let f = |remote_write_count: usize, healthy_idx: &[usize], replicas: usize| {
            let samples = [Sample { value: 0.0, timestamp: 0 }];
            let labels: Vec<_> = (0..100_000).map(|i| [Label::owned("label", i.to_string())]).collect();
            let tss: Vec<_> = labels.iter().map(|labels| TimeSeries { labels, samples: &samples }).collect();
            let nodes: Vec<String> = (0..remote_write_count).map(|i| format!("node{i}")).collect();
            let sharder = Sharder::new(&nodes, Vec::new(), Vec::new(), replicas);

            let mut active_time_series_by_nodes = vec![HashSet::new(); remote_write_count];
            let mut avg_active_time_series = |healthy_idx: &[usize]| {
                let shards = sharder.shard(&tss, healthy_idx);
                assert_eq!(shards.iter().map(Vec::len).sum::<usize>(), tss.len() * replicas);
                for (shard, &node) in shards.iter().zip(healthy_idx) {
                    active_time_series_by_nodes[node].extend(shard.iter().map(|ts| &ts.labels[0].value));
                }
                active_time_series_by_nodes.iter().map(HashSet::len).sum::<usize>() / remote_write_count
            };
            let avg1 = avg_active_time_series(healthy_idx) as f64;
            // removed last node
            let avg2 = avg_active_time_series(&healthy_idx[..healthy_idx.len() - 1]) as f64;

            let changed = ((avg2 - avg1) / avg1).abs();
            let threshold = 3.0 / remote_write_count as f64;
            assert!(
                changed < threshold,
                "average active time series before: {avg1}, after: {avg2}, changed: {changed:.2}. threshold: {threshold:.2}"
            );
        };
        f(5, &[0, 1, 2, 3, 4], 1);
        f(5, &[0, 1, 2, 3, 4], 2);
        f(10, &[0, 1, 2, 3, 4, 5, 6, 7, 9], 1);
        f(10, &[0, 1, 2, 3, 4, 5, 6, 7, 9], 3);
    }

    #[test]
    fn calculate_healthy_rwctx_idx() {
        let f = |total: usize, healthy_idx: &[usize], unhealthy_idx: &[usize]| {
            let all: Vec<usize> = (0..total).collect();
            let healthy: Vec<usize> = all.iter().copied().filter(|i| healthy_idx.contains(i)).collect();
            let (got_healthy_idx, got_unhealthy_idx) = calculate_healthy_idx(&all, &healthy);
            assert_eq!(got_healthy_idx, healthy_idx);
            assert_eq!(got_unhealthy_idx, unhealthy_idx);
        };
        f(5, &[0, 1, 2, 3, 4], &[]);
        f(5, &[0, 1, 2, 4], &[3]);
        f(5, &[2, 4], &[0, 1, 3]);
        f(5, &[0, 2, 4], &[1, 3]);
        f(5, &[], &[0, 1, 2, 3, 4]);
        f(5, &[4], &[0, 1, 2, 3]);
        f(1, &[0], &[]);
        f(1, &[], &[0]);
    }

    #[test]
    fn shard_labels() {
        let nodes: Vec<String> = (0..3).map(|i| format!("node{i}")).collect();
        let labels = |names: &[&str]| names.iter().map(|&n| n.to_owned()).collect::<Vec<_>>();
        let series: Vec<_> = (0..100).map(|i| [Label::new("a", "x"), Label::owned("b", i.to_string())]).collect();
        let tss: Vec<_> = series.iter().map(|labels| TimeSeries { labels, samples: &[] }).collect();
        let used_shards = |sharder: Sharder| sharder.shard(&tss, &[0, 1, 2]).iter().filter(|s| !s.is_empty()).count();
        assert_eq!(used_shards(Sharder::new(&nodes, labels(&["a"]), Vec::new(), 1)), 1);
        assert_eq!(used_shards(Sharder::new(&nodes, Vec::new(), labels(&["b"]), 1)), 1);
        assert_eq!(used_shards(Sharder::new(&nodes, labels(&["b"]), Vec::new(), 1)), 3);
        assert_eq!(used_shards(Sharder::new(&nodes, Vec::new(), Vec::new(), 1)), 3);
    }
}
