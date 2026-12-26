//! Sharding of targets among the members of a scraper cluster.
use std::sync::atomic::{AtomicI64, Ordering};

use parking_lot::RwLock;
use vm_protocol::promutil::Labels;
use vm_runtime::fatalf;
use vm_runtime::gofmt::Quoted;
use xxhash_rust::xxh64::xxh64;

use crate::flags::{CLUSTER_MEMBER_NUM, CLUSTER_MEMBERS_COUNT, CLUSTER_SHARD_BY_LABELS};

static MEMBER_ID: AtomicI64 = AtomicI64::new(0);
static SHARD_BY_LABELS: RwLock<Vec<String>> = RwLock::new(Vec::new());

pub(crate) fn member_id() -> i64 {
    MEMBER_ID.load(Ordering::Relaxed)
}

pub(crate) fn must_init_cluster_member_id() {
    let raw = CLUSTER_MEMBER_NUM.get().as_str();
    // Pod names of Kubernetes StatefulSets end with the member number.
    let s = raw.rsplit_once('-').map_or(raw, |(_, n)| n);
    let n: i64 = match s.parse() {
        Ok(n) => n,
        Err(e) => fatalf!("cannot parse -promscrape.cluster.memberNum={}: {}", Quoted(raw), e),
    };
    let count = *CLUSTER_MEMBERS_COUNT.get();
    if count < 1 {
        fatalf!("-promscrape.cluster.membersCount can't be lower than 1: got {}", count);
    }
    if n < 0 || n >= count {
        fatalf!(
            "-promscrape.cluster.memberNum must be in the range [0..{}] according to -promscrape.cluster.membersCount={}",
            count,
            count
        );
    }
    MEMBER_ID.store(n, Ordering::Relaxed);
}

pub(crate) fn init_cluster_shard_by_labels() {
    set_shard_by_labels(&CLUSTER_SHARD_BY_LABELS.get().0);
}

pub(crate) fn set_shard_by_labels(labels: &[String]) {
    let mut sorted = labels.to_vec();
    sorted.sort();
    *SHARD_BY_LABELS.write() = sorted;
}

pub(crate) fn append_scrape_work_key(dst: &mut Vec<u8>, labels: &Labels) {
    let original_len = dst.len();
    let push = |dst: &mut Vec<u8>, name: &[u8], value: &[u8]| {
        dst.extend_from_slice(name);
        dst.push(b'=');
        dst.extend_from_slice(value);
        dst.push(b',');
    };
    for name in SHARD_BY_LABELS.read().iter() {
        if let Some(label) = labels.labels.iter().find(|l| *l.name == *name.as_bytes()) {
            push(dst, &label.name, &label.value);
        }
    }
    // All the labels are used if none of the configured ones is present.
    if dst.len() == original_len {
        for label in &labels.labels {
            push(dst, &label.name, &label.value);
        }
    }
}

pub(crate) fn get_cluster_member_nums_for_scrape_work(
    key: &[u8],
    members_count: i64,
    replicas_count: i64,
) -> Vec<i64> {
    if members_count <= 1 {
        return vec![0];
    }
    let idx = (xxh64(key, 0) % members_count as u64) as i64;
    (0..replicas_count.max(1)).map(|i| (idx + i) % members_count).collect()
}
