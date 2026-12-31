//! `netstorage_test.go`, and checks of the parts which need no nodes.
use std::sync::Once;

use esm_runtime::flagutil::parse_args;

use super::*;

/// Flags can be set only before they are read, so all the tests which create nodes call this.
fn set_flags() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        parse_args(["-vmstorageDialTimeout=1ms".to_owned()]).expect("cannot set vmstorageDialTimeout flag");
    });
}

fn addrs(addrs: &[&str]) -> Vec<String> {
    addrs.iter().map(ToString::to_string).collect()
}

#[test]
fn init_stop_nodes() {
    set_flags();
    let f = |nodes: &[&str]| {
        for _ in 0..3 {
            init(&addrs(nodes), 0);
            std::thread::yield_now();
            must_stop();
        }
    };
    f(&["host1", "host2"]);

    // Try initializing the netstorage with bigger number of nodes
    f(&["host1", "host2", "host3"]);

    // Try initializing the netstorage with smaller number of nodes
    f(&["host1"]);
}

/// Creates nodes which aren't connected and have no threads.
fn new_bucket(
    nodes: &[&str],
    enable_slowness_rerouting: bool,
    max_buf_size: usize,
) -> (StorageNodesBucket, Sender<()>) {
    set_flags();
    let ms = Arc::new(Set::new());
    let (stop_tx, stop) = crossbeam_channel::bounded(0);
    let options = NodeOptions { rpc_call: METRIC_ROWS_RPC_CALL, drop_rows_on_overload: false, max_buf_size, stop };
    let snb = StorageNodesBucket {
        nodes_hash: ConsistentHash::new(nodes, 0),
        sns: nodes.iter().map(|addr| StorageNode::new(&ms, addr, options.clone())).collect(),
        ms,
        row_hasher: hash_metric_row,
        max_buf_size_per_request: max_buf_size,
        enable_slowness_rerouting,
        stop: Mutex::default(),
        threads: Mutex::default(),
    };
    (snb, stop_tx)
}

#[test]
fn allow_rerouting() {
    // The nodes are given by their saturation and whether they are ready.
    let f = |nodes: &[(f64, bool)], source_idx: usize, disable_rerouting: bool, expected: bool| {
        let names: Vec<String> = (0..nodes.len()).map(|i| format!("addr{i}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let (snb, _stop) = new_bucket(&names, is_slowness_rerouting_enabled(1, disable_rerouting), 1024);
        for (sn, &(saturation, is_ready)) in snb.sns.iter().zip(nodes) {
            sn.set_state(saturation, is_ready);
        }
        let actual = snb.allow_slowness_rerouting(&snb.sns[source_idx]);
        assert_eq!(actual, expected, "unexpected result for source_idx={source_idx} from {nodes:?}");
    };

    // rerouting triggered on the slowest node
    f(&[(0.49 * 1.2, true), (0.49, true), (0.49, true)], 0, false, true);

    // 20 vmstorage nodes, we allow to perform rerouting from the slowest nodes if its saturation is higher than the p90 node than 20%.
    f(
        &[
            (0.49 * 1.21, true),
            (0.49 * 1.19, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
        ],
        0,
        false,
        true,
    );

    // 20 vmstorage nodes, we don't allow to perform rerouting from the slowest nodes if its saturation isn't higher than the p90 node than 20%.
    f(
        &[
            (0.49 * 1.2, true),
            (0.49 * 1.1, true),
            (0.49 * 1.1, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
            (0.49, true),
        ],
        0,
        false,
        false,
    );

    // rerouting not triggered on the slowest node because the cluster is significantly overloaded.
    f(&[(0.81 * 1.2, true), (0.81, true), (0.81, true), (0.68, true), (0.68, true)], 0, false, false);

    // rerouting not triggered on the slowest node because the slowest node is not significantly slower than others
    f(&[(0.49 * 1.1, true), (0.49, true), (0.49, true)], 0, false, false);

    // rerouting not triggered because rerouting disabled by flag
    f(&[(0.49 * 1.2, true), (0.49, true), (0.49, true)], 0, true, false);

    // rerouting not triggered because snSource not the slowest
    f(&[(0.61, true), (0.501, true), (0.1, true)], 2, false, false);

    // rerouting not triggered if not enough nodes
    f(&[(0.49, true), (0.01, true)], 0, false, false);

    // rerouting not triggered if not enough ready nodes
    f(&[(0.81, true), (0.01, true), (0.01, false), (0.01, false)], 0, false, false);

    // rerouting triggered if enough ready nodes
    f(&[(0.81, true), (0.01, true), (0.01, true), (0.0, false)], 0, false, true);
}

#[test]
fn get_max_buf_size_per_insert_ctx_storage_node() {
    let f = |mem, concurrency, netstorage_count, threshold: usize| {
        let result = super::get_max_buf_size_per_insert_ctx_storage_node(mem, concurrency, netstorage_count);
        assert!(result <= threshold, "got {result} bytes, expected not exceeding {threshold}");
    };

    // 26MiB * 2 * 5 = 260 MiB, roughly 1/4 of 1 GiB.
    f(1024 * 1024 * 1024, 2, 5, 26 * 1024 * 1024);

    // not enough memory, high concurrency and storages
    f(1024 * 1024 * 1024, 96, 50, 1024 * 1024);

    // a lot of memory, a few storages & concurrency
    f(1024 * 1024 * 1024, 1, 5, 30 * 1024 * 1024);
}

#[test]
fn get_max_buf_size_per_storage_node() {
    let f = |mem, netstorage_count, threshold: usize| {
        let result = super::get_max_buf_size_per_storage_node(mem, netstorage_count);
        assert!(result <= threshold, "got {result} bytes, expected not exceeding {threshold}");
    };

    // 1 GiB / 4 / 5 / 2 = ~25 MiB per node, ~5*2*25MiB = 250MiB = 1/4 of 1 GiB.
    f(1024 * 1024 * 1024, 5, 26 * 1024 * 1024);

    // many storages: 1 GiB / 4 / 50 / 2 = ~2.5 MiB, clamped to min 1 MiB
    f(1024 * 1024 * 1024, 50, 2 * 1024 * 1024 + 600 * 1024);

    // a lot of memory, few storages: clamped to max 30 MiB
    f(1024 * 1024 * 1024, 1, 30 * 1024 * 1024);
}

fn row(name: &[u8]) -> Vec<u8> {
    let mut buf = Vec::new();
    esm_storage::storage::marshal_metric_row(&mut buf, name, 1, 2.0);
    buf
}

fn rows_per_node(snb: &StorageNodesBucket) -> Vec<usize> {
    snb.sns.iter().map(|sn| sn.br.lock().rows).collect()
}

#[test]
fn reroutes_rows_of_unavailable_nodes() {
    for enable_slowness_rerouting in [false, true] {
        let (snb, stop) = new_bucket(&["a", "b", "c"], enable_slowness_rerouting, 1 << 20);
        let buf: Vec<u8> = (0..300u32).flat_map(|i| row(&i.to_be_bytes())).collect();
        snb.push(1, &buf, 300).unwrap();
        assert_eq!(rows_per_node(&snb), [0, 300, 0]);

        // The rows are distributed by their hashes among the nodes which are ready.
        snb.sns[1].set_state(0.0, false);
        snb.push(1, &buf, 300).unwrap();
        let rows = rows_per_node(&snb);
        assert_eq!((rows[1], rows[0] + rows[2]), (300, 300));
        assert!(rows[0] > 100 && rows[2] > 100, "{rows:?}");

        // Nothing is accepted after the stop.
        drop(stop);
        let err = format!("{:#}", snb.push(1, &buf, 300).unwrap_err());
        let want = "error when re-routing rows from b: cannot send 300 rows because of graceful shutdown";
        assert!(err.ends_with(want), "{err}");
    }
}

#[test]
fn reroutes_rows_of_slow_nodes() {
    let one = row(&[0; 4]).len();
    let (snb, _stop) = new_bucket(&["a", "b", "c"], true, 10 * one);
    for (sn, saturation) in snb.sns.iter().zip([0.1, 0.5, 0.1]) {
        sn.set_state(saturation, true);
    }
    let buf: Vec<u8> = (0..8u32).flat_map(|i| row(&i.to_be_bytes())).collect();
    snb.push(1, &buf, 8).unwrap();
    // The node takes the rows which fit, and the other nodes get the rest.
    snb.push(1, &buf, 8).unwrap();
    let rows = rows_per_node(&snb);
    assert_eq!((rows[1], rows[0] + rows[2]), (10, 6));
}

#[test]
fn drops_series_which_do_not_fit() {
    let (snb, _stop) = new_bucket(&["a"], true, 100);
    let mut br = BufRows::default();
    let mut add = |name: &[u8]| {
        br.add_row(&snb, 0, |buf| {
            buf.extend(row(name));
            Ok(())
        })
        .unwrap();
        (br.rows, rows_per_node(&snb)[0])
    };
    assert_eq!(add(&[1; 10]), (1, 0));
    assert_eq!(add(&[2; 200]), (1, 0));
    // The first row is sent, since the second one doesn't fit the buffer of the request.
    assert_eq!(add(&[3; 70]), (1, 1));
}
