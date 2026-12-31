use std::net::TcpListener;

use esm_testutil::with_go_timeout;

use super::*;
use crate::handshake;

fn no_cancel() -> Result<()> {
    Ok(())
}

fn test_conn_pool_start_stop(name: &str, ms: &Set) {
    let dial_timeout = Duration::from_secs(5);
    let compress_level = 1;
    let cps: Vec<_> = (0..5)
        .map(|i| {
            let addr = format!("host-{i}");
            ConnPool::new(ms, name, &addr, handshake::esselect_client, compress_level, dial_timeout, Duration::ZERO)
        })
        .collect();
    for cp in cps {
        cp.must_stop();
        // Make sure that get works properly after must_stop
        assert!(cp.get(&no_cancel).is_err(), "expecting an error after must_stop");
    }
}

#[test]
fn conn_pool_start_stop_serial() {
    let ms = Set::new();
    test_conn_pool_start_stop("foobar", &ms);
    ms.unregister_all_metrics();
}

#[test]
fn conn_pool_start_stop_concurrent() {
    let ms = Set::new();
    let concurrency = 5;
    with_go_timeout(Duration::from_secs(5), || {
        std::thread::scope(|s| {
            for i in 0..concurrency {
                let ms = &ms;
                s.spawn(move || test_conn_pool_start_stop(&format!("foobar_{i}"), ms));
            }
        });
    });
    ms.unregister_all_metrics();
}

/// A TCP server which accepts connections and does nothing with them.
fn new_mock_server() -> String {
    let ln = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = ln.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let _conns: Vec<_> = ln.incoming().collect();
    });
    addr
}

fn mock_handshake(c: Arc<dyn Conn>, _: i32) -> Result<BufferedConn> {
    BufferedConn::new(c, 0, false)
}

fn new_test_pool(addr: &str) -> Arc<ConnPool> {
    ConnPool::new(&Set::new(), "test-pool", addr, mock_handshake, 1, Duration::from_secs(5), Duration::ZERO)
}

/// Tests the limit on concurrent dials: 256 threads get connections at once. Some of them dial new ones, and the
/// others race for these and for the connections which are returned to the pool.
#[test]
fn get_put_dial_connection_pool() {
    let cp = new_test_pool(&new_mock_server());
    let concurrency = 256;
    let (conns_tx, conns_rx) = crossbeam_channel::bounded(concurrency);

    std::thread::scope(|s| {
        // concurrent create connections
        for _ in 0..concurrency {
            s.spawn(|| {
                let conn = cp.get(&no_cancel).expect("get conn from connection pool");
                conns_tx.send(conn).unwrap();
            });
        }
        // concurrent return connections to pool.
        for _ in 0..concurrency {
            s.spawn(|| {
                let conn = conns_rx.recv().unwrap();
                std::thread::sleep(Duration::from_millis(10));
                cp.put(conn);
            });
        }
    });
    assert!(cp.dials.0.is_empty());
}

#[test]
fn conn_pool_get_existing_or_dial_new_conn() {
    let cp = new_test_pool(&new_mock_server());

    let conn = cp.get(&no_cancel).expect("could not get conn from connection pool");
    cp.put(conn);
    assert_eq!(cp.state.lock().conns.len(), 1, "expecting 1 connection in the pool");
    // dial a new conn rather than getting one from pool.
    let conn = cp.dial(&no_cancel).expect("could not create new conn");
    cp.put(conn);
    assert_eq!(cp.state.lock().conns.len(), 2, "expecting 2 connections in the pool");
}

/// An error of the last dial is returned until the address is available again.
#[test]
fn unavailable_addr() {
    let ln = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = ln.local_addr().unwrap().to_string();
    drop(ln);
    let cp = new_test_pool(&addr);
    let want = format!("cannot dial {addr}: dial tcp4 {addr}: connect: connection refused");
    for result in [cp.get(&no_cancel), cp.dial(&no_cancel)] {
        let err = format!("{:#}", result.err().unwrap());
        // Windows has other texts, which depend on its language.
        let want = if cfg!(windows) { want.trim_end_matches("connection refused") } else { &want };
        assert!(err.starts_with(want) && (cfg!(windows) || err == want), "{err}");
    }
    assert!(cp.is_unavailable());

    let _ln = TcpListener::bind(&addr).unwrap();
    cp.dial_idle_conn();
    assert!(!cp.is_unavailable());
    cp.get(&no_cancel).unwrap();
}

/// Connections closed by the peer aren't returned after a while, and most of the idle ones are closed.
#[test]
fn idle_conns() {
    let ln = TcpListener::bind("127.0.0.1:0").unwrap();
    let cp = new_test_pool(&ln.local_addr().unwrap().to_string());
    let mut peers = vec![ln.accept().unwrap().0];
    for _ in 0..4 {
        let bc = cp.dial(&no_cancel).unwrap();
        peers.push(ln.accept().unwrap().0);
        cp.put(bc);
    }
    let age = |secs: u64| {
        let now = fasttime::unix_timestamp();
        cp.state.lock().conns.iter_mut().for_each(|c| c.last_active_time = now - secs);
    };
    // The pool returns the last connection first.
    age(FRESH_CONN_AGE + 1);
    drop(peers.split_off(3));
    let bc = cp.get(&no_cancel).unwrap();
    assert_eq!(cp.state.lock().conns.len(), 2);
    let closed = cp.dial(&no_cancel).unwrap();
    cp.put(bc);
    cp.put(closed);
    assert_eq!(cp.state.lock().conns.len(), 4);
    cp.close_idle_conns();
    assert_eq!(cp.state.lock().conns.len(), 4);
    age(MAX_IDLE_AGE + 1);
    cp.close_idle_conns();
    assert_eq!(cp.state.lock().conns.len(), MIN_IDLE_CONNS);
}

/// Waiting for a dial ends when the request is canceled.
#[test]
fn canceled_requests() {
    let cp = new_test_pool(&new_mock_server());
    cp.state.lock().conns.clear();
    let slots = std::iter::repeat_with(|| cp.dials.0.try_send(())).take_while(Result::is_ok).count();
    assert!((8..=64).contains(&slots));
    let canceled = || bail!("context canceled");
    for result in [cp.get(&canceled), cp.dial(&canceled)] {
        assert_eq!(result.err().unwrap().to_string(), "context canceled");
    }
}
