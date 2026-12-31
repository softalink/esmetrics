use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use esm_testutil::with_go_timeout;

use super::*;

/// Runs a handshake, and a second one nested inside the established connection.
fn test_handshake(client: Func, server: Func) {
    let (c, s) = pipe();
    let server_thread = std::thread::spawn(move || {
        let outer = server(Arc::new(s), 3).expect("error on outer handshake");
        client(Arc::new(outer), 3).expect("error on inner handshake");
    });
    with_go_timeout(Duration::from_secs(5), || {
        let outer = client(Arc::new(c), 0).expect("error on outer handshake");
        server(Arc::new(outer), 0).expect("error on inner handshake");
        server_thread.join().unwrap();
    });
}

#[test]
fn vminsert_handshake() {
    test_handshake(super::esinsert_client, super::esinsert_server);
}

#[test]
fn vmselect_handshake() {
    test_handshake(super::esselect_client, super::esselect_server);
}

#[test]
fn vmselect_server_tcp_healthcheck() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    drop(TcpStream::connect(listener.local_addr().unwrap()).unwrap());
    let (s, _) = listener.accept().unwrap();
    let err = esselect_server(Arc::new(SocketConn::new(s)), 0).err().unwrap();
    assert!(is_tcp_healthcheck(&err), "{err:#}");
}
