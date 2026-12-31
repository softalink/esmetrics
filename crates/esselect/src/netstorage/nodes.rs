//! The storage nodes given by `-storageNode`, and their groups.
use std::sync::Arc;
use std::thread;

use esm_http::netutil::parse_group_addr;
use esm_runtime::metrics::{self, Set};
use esm_runtime::panicf;

use super::flags::REPLICATION_FACTOR;
use super::node::StorageNode;

/// `storageNodesGroup`
#[derive(Debug, PartialEq, Eq)]
pub(super) struct NodeGroup {
    /// The index of the group.
    pub(super) id: usize,
    pub(super) name: String,
    pub(super) replication_factor: i64,
    /// The number of nodes in the group.
    pub(super) nodes_count: usize,
}

/// Returns the groups of the addresses in the order of the addresses.
fn new_node_groups(addrs: &[String]) -> Vec<NodeGroup> {
    let mut groups: Vec<NodeGroup> = Vec::new();
    for addr in addrs {
        let (name, _) = parse_group_addr(addr);
        match groups.iter_mut().find(|g| g.name == name) {
            Some(g) => g.nodes_count += 1,
            None => groups.push(NodeGroup {
                id: groups.len(),
                name: name.to_owned(),
                replication_factor: REPLICATION_FACTOR.get().get(name),
                nodes_count: 1,
            }),
        }
    }
    groups
}

/// All the storage nodes. [`Self::must_stop`] must be called when they are no longer needed.
pub struct StorageNodes {
    pub(super) nodes: Vec<Arc<StorageNode>>,
    pub(super) groups_count: usize,
    metrics: Arc<Set>,
}

impl StorageNodes {
    /// Creates the nodes for the addresses `[group/]host[:port]`, and tries to connect to them.
    pub fn new(addrs: &[String]) -> Self {
        if addrs.is_empty() {
            panicf!("BUG: addrs must be non-empty");
        }
        let groups: Vec<_> = new_node_groups(addrs).into_iter().map(Arc::new).collect();
        let ms = Arc::new(Set::new());
        let new_node = |addr: &String| {
            let (name, addr) = parse_group_addr(addr);
            let Some(group) = groups.iter().find(|g| g.name == name) else {
                panicf!("BUG: missing group {name}");
            };
            Arc::new(StorageNode::new(&ms, Arc::clone(group), addr))
        };
        // Connect to the nodes in parallel in order to speed up the initialization for big number of storage nodes.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/4364
        let nodes = thread::scope(|scope| {
            let new_node = &new_node;
            let start = |addr| (addr, thread::Builder::new().spawn_scoped(scope, move || new_node(addr)));
            let threads: Vec<_> = addrs.iter().map(start).collect();
            threads
                .into_iter()
                .map(|(addr, thread)| match thread {
                    Ok(thread) => thread.join().unwrap_or_else(|e| std::panic::resume_unwind(e)),
                    Err(_) => new_node(addr),
                })
                .collect()
        });
        metrics::register_set(&ms);
        Self { nodes, groups_count: groups.len(), metrics: ms }
    }

    /// Closes the connections to the nodes.
    pub fn must_stop(&self) {
        self.nodes.iter().for_each(|node| node.must_stop());
        metrics::unregister_set(&self.metrics, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addrs(addrs: &[&str]) -> Vec<String> {
        addrs.iter().map(|&a| a.to_owned()).collect()
    }

    #[test]
    fn node_groups() {
        let groups = new_node_groups(&addrs(&["a/h1", "h2", "b/h3:1", "a/h4"]));
        let got: Vec<_> = groups.iter().map(|g| (g.id, g.name.as_str(), g.nodes_count)).collect();
        assert_eq!(got, [(0, "a", 2), (1, "", 1), (2, "b", 1)]);
    }
}
