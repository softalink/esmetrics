//! Which failed nodes make a response partial or fail it.
use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};

use esm_http::httpserver::ErrorWithStatusCode;
use esm_promql::searchutil::Deadline;
use esm_runtime::{clock, metrics};

use super::super::errors::new_remote_error;
use super::super::nodes::NodeGroup;
use super::*;

/// Creates nodes of the groups with the given numbers of nodes. Nothing listens at their addresses.
fn new_nodes(nodes_per_group: &[usize], replication_factor: i64) -> StorageNodes {
    static NEXT_PORT: AtomicUsize = AtomicUsize::new(1);
    let mut addrs = Vec::new();
    for (group, &count) in nodes_per_group.iter().enumerate() {
        addrs.extend((0..count).map(|_| format!("g{group}/127.0.0.1:{}", NEXT_PORT.fetch_add(1, Ordering::Relaxed))));
    }
    let mut nodes = StorageNodes::new(&addrs);
    for node in &mut nodes.nodes {
        let node = Arc::get_mut(node).unwrap();
        let NodeGroup { id, name, nodes_count, .. } = &*node.group;
        let group = NodeGroup { id: *id, name: name.clone(), replication_factor, nodes_count: *nodes_count };
        node.group = Arc::new(group);
    }
    nodes
}

fn request_context() -> RequestContext {
    (&Deadline::new(clock::now_nanos(), Duration::from_secs(60), "")).into()
}

struct Case {
    nodes_per_group: &'static [usize],
    replication_factor: i64,
    global_factor: i64,
    failed: &'static [usize],
}

/// The number of the received results and whether the response is partial.
fn run(case: &Case, deny_partial_response: bool, err: fn() -> anyhow::Error) -> Result<(usize, bool)> {
    let nodes = new_nodes(case.nodes_per_group, case.replication_factor);
    let failed = case.failed;
    let mut results = 0;
    let qt = Tracer::new(false, format_args!(""));
    let request =
        nodes.request(&request_context(), &qt, move |_, _, i, _| if failed.contains(&i) { Err(err()) } else { Ok(()) });
    let replication = Replication { global_factor: case.global_factor, skip_slow_replicas: false };
    let counter = metrics::Counter::default();
    let is_partial = request.collect_replicated(replication, deny_partial_response, &counter, |()| results += 1);
    nodes.must_stop();
    let is_partial = is_partial?;
    assert_eq!(counter.get(), u64::from(is_partial));
    Ok((results, is_partial))
}

#[test]
fn partial_responses() {
    let f = |nodes_per_group, replication_factor, global_factor, failed: &'static [usize], want_partial: bool| {
        let case = Case { nodes_per_group, replication_factor, global_factor, failed };
        let err = || anyhow!("unavailable");
        let nodes_count = nodes_per_group.iter().sum::<usize>();
        let got = run(&case, false, err).unwrap();
        assert_eq!(got, (nodes_count - failed.len(), want_partial), "{nodes_per_group:?} {failed:?}");
        let denied = run(&case, true, err);
        assert_eq!(denied.is_err(), want_partial, "{nodes_per_group:?} {failed:?}");
        if let Err(err) = denied {
            assert_eq!(find::<ErrorWithStatusCode>(&err).map(|e| e.status_code), Some(503));
        }
    };
    f(&[1], 1, 1, &[], false);
    f(&[3], 1, 1, &[], false);
    f(&[3], 1, 1, &[1], true);
    f(&[3], 1, 1, &[0, 1], true);
    // Every sample is on two nodes.
    f(&[3], 2, 1, &[2], false);
    f(&[3], 2, 1, &[0, 2], true);
    // Every group has other data.
    f(&[2, 2], 1, 1, &[3], true);
    f(&[2, 2], 2, 1, &[1, 3], false);
    f(&[2, 2], 2, 1, &[2, 3], true);
    // Every sample is in two groups.
    f(&[2, 2], 1, 2, &[2, 3], false);
    f(&[2, 2], 1, 2, &[0], false);
    f(&[2, 2], 1, 2, &[0, 3], true);
    f(&[2, 2], 2, 2, &[0, 2, 3], false);
}

#[test]
fn all_nodes_failed() {
    let case = Case { nodes_per_group: &[2], replication_factor: 1, global_factor: 1, failed: &[0, 1] };
    let err = run(&case, false, || anyhow!("unavailable")).unwrap_err();
    assert_eq!(find::<ErrorWithStatusCode>(&err).unwrap().status_code, 503);
}

/// These errors fail the request, although the replication factor allows for a failed node.
#[test]
fn fatal_errors() {
    let case = Case { nodes_per_group: &[3], replication_factor: 2, global_factor: 1, failed: &[1] };
    let err = run(&case, false, || new_remote_error(b"too many series").context("foo")).unwrap_err();
    assert_eq!(format!("{err:#}"), "foo: too many series");
    let err = run(&case, false, || LimitExceededError("too many samples".to_owned()).into()).unwrap_err();
    assert_eq!(format!("{err:#}"), "too many samples");
    let err = run(&case, false, || anyhow!("disk is full").context(TmpBlocksFileError)).unwrap_err();
    assert_eq!(find::<ErrorWithStatusCode>(&err).unwrap().status_code, 503);

    // The errors of an overloaded node and of other vmselect nodes are temporary.
    for msg in
        ["see -search.maxConcurrentRequests=1", "vmselectClusterNative: foo", "-clusternative.maxConcurrentRequests"]
    {
        static MSG: parking_lot::Mutex<&str> = parking_lot::Mutex::new("");
        *MSG.lock() = msg;
        let got = run(&case, true, || new_remote_error(MSG.lock().as_bytes())).unwrap();
        assert_eq!(got, (2, false), "{msg}");
    }
}

/// The request doesn't wait for a node which has only copies, and tells it to stop.
#[test]
fn skip_slow_replicas() {
    let nodes = new_nodes(&[3], 2);
    let is_canceled = Arc::new(Barrier::new(2));
    let node_canceled = Arc::clone(&is_canceled);
    let qt = Tracer::new(true, format_args!("test"));
    let request = nodes.request(&request_context(), &qt, move |ctx, _, i, _| {
        if i == 1 {
            while ctx.err().is_none() {
                std::thread::sleep(Duration::from_millis(1));
            }
            node_canceled.wait();
        }
        Ok(i)
    });
    let mut results = Vec::new();
    let replication = Replication { global_factor: 1, skip_slow_replicas: true };
    let counter = metrics::Counter::default();
    assert!(!request.collect_replicated(replication, true, &counter, |i| results.push(i)).unwrap());
    results.sort_unstable();
    assert_eq!(results, [0, 2]);
    is_canceled.wait();
    qt.done();
    assert!(qt.to_json().contains("cancel request because -search.skipSlowReplicas is set"));
    nodes.must_stop();
}

#[test]
fn collect_all_needs_every_node() {
    let nodes = new_nodes(&[3], 3);
    let qt = Tracer::new(false, format_args!(""));
    let mut results = 0;
    nodes.request(&request_context(), &qt, |_, _, _, _| Ok(())).collect_all(|()| results += 1).unwrap();
    assert_eq!(results, 3);
    let request =
        nodes.request(&request_context(), &qt, |_, _, i, _| if i == 2 { Err(anyhow!("foo")) } else { Ok(()) });
    assert_eq!(request.collect_all(|()| {}).unwrap_err().to_string(), "foo");
    nodes.must_stop();
}
