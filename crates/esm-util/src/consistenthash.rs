//! `lib/consistenthash`: rendezvous hashing of items among nodes.
//!
//! - <https://www.eecs.umich.edu/techreports/cse/96/CSE-TR-316-96.pdf>
//! - <https://github.com/dgryski/go-rendezvous>
//! - <https://dgryski.medium.com/consistent-hashing-algorithmic-tradeoffs-ef6b8e2fcae8>
use xxhash_rust::xxh64::xxh64;

/// Chooses a node for a hash, so that a change of the nodes moves as few hashes as possible.
pub struct ConsistentHash {
    hash_seed: u64,
    node_hashes: Vec<u64>,
}

impl ConsistentHash {
    pub fn new<S: AsRef<str>>(nodes: &[S], hash_seed: u64) -> Self {
        let node_hashes = nodes.iter().map(|n| xxh64(n.as_ref().as_bytes(), 0)).collect();
        Self { hash_seed, node_hashes }
    }

    /// Returns the index of the node `h` belongs to, skipping the nodes at `exclude_idxs`.
    pub fn get_node_idx(&self, h: u64, exclude_idxs: &[usize]) -> usize {
        // If all the nodes are excluded, then none are. This balances the load better than
        // selecting some static node.
        let exclude_idxs = if exclude_idxs.len() == self.node_hashes.len() { &[] } else { exclude_idxs };
        let h = h ^ self.hash_seed;
        let (mut max, mut idx) = (0, 0);
        for (i, node_hash) in self.node_hashes.iter().enumerate() {
            if exclude_idxs.contains(&i) {
                continue;
            }
            let m = fast_hash_uint64(node_hash ^ h);
            if m > max {
                (max, idx) = (m, i);
            }
        }
        idx
    }
}

fn fast_hash_uint64(mut x: u64) -> u64 {
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    x.wrapping_mul(2_685_821_657_736_338_717)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::go_rand::GoRand;

    #[test]
    fn consistent_hash() {
        let mut r = GoRand::new(1);

        let nodes = ["node1", "node2", "node3", "node4"];
        let rh = ConsistentHash::new(&nodes, 0);

        let keys: Vec<u64> = (0..100_000).map(|_| r.uint64()).collect();
        let mut per_idx_counts = vec![0; nodes.len()];
        let mut key_indexes = Vec::with_capacity(keys.len());
        for &k in &keys {
            let idx = rh.get_node_idx(k, &[]);
            per_idx_counts[idx] += 1;
            key_indexes.push(idx);
        }
        // verify that the number of selected node indexes per each node is roughly the same
        let expected = keys.len() as f64 / nodes.len() as f64;
        for &n in &per_idx_counts {
            let p = (f64::from(n) - expected).abs() / expected;
            assert!(p <= 0.005, "uneven number of per-index items {p}: {per_idx_counts:?}");
        }
        // Ignore a single node and verify that the selection for the remaining nodes is even
        let mut per_idx_counts = vec![0; nodes.len()];
        let idxs_exclude = [1];
        let mut index_mismatches = 0;
        for (&k, &key_index) in keys.iter().zip(&key_indexes) {
            let idx = rh.get_node_idx(k, &idxs_exclude);
            per_idx_counts[idx] += 1;
            if key_index != idx {
                index_mismatches += 1;
            }
        }
        let max_index_mismatches = keys.len() as f64 / nodes.len() as f64;
        assert!(
            f64::from(index_mismatches) <= max_index_mismatches,
            "too many index mismatches after excluding a node; got {index_mismatches}; want no more than {max_index_mismatches}"
        );
        let expected = keys.len() as f64 / (nodes.len() - 1) as f64;
        for (i, &n) in per_idx_counts.iter().enumerate() {
            if i == idxs_exclude[0] {
                assert_eq!(n, 0, "unexpected non-zero items for excluded index {i}");
                continue;
            }
            let p = (f64::from(n) - expected).abs() / expected;
            assert!(p <= 0.005, "uneven number of per-index items {p}: {per_idx_counts:?}");
        }
    }

    #[test]
    fn all_nodes_excluded() {
        let rh = ConsistentHash::new(&["a", "b", "c"], 0);
        for h in 0..100 {
            assert_eq!(rh.get_node_idx(h, &[0, 1, 2]), rh.get_node_idx(h, &[]));
        }
    }
}
