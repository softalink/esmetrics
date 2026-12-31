//! The HAProxy proxy protocol v2, <https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt>.
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use esm_runtime::logger::{self, LogThrottler};
use esm_runtime::os::RawFd;

use super::Stream;

const V2_IDENTIFIER: &[u8; 12] = b"\r\n\r\n\x00\r\nQUIT\n";

/// Reads the header from `r`. Returns the sender address, or `None` for the `LOCAL` command.
pub fn read_proxy_proto(r: &mut impl Read) -> Result<Option<SocketAddr>> {
    // 12 identifier bytes, version and command, family and protocol, payload length.
    let mut header = [0u8; 16];
    r.read_exact(&mut header).context("cannot read proxy protocol header")?;
    let ident = &header[..12];
    if ident != V2_IDENTIFIER {
        bail!(
            "unexpected proxy protocol header: {:?}; want {:?}",
            String::from_utf8_lossy(ident),
            String::from_utf8_lossy(V2_IDENTIFIER)
        );
    }
    let (version, command) = (header[12] >> 4, header[12] & 0x0f);
    let (family, proto) = (header[13] >> 4, header[13] & 0x0f);
    if version != 2 {
        bail!("unsupported proxy protocol version, only v2 protocol version is supported, got: {version}");
    }
    // UNSPEC with the LOCAL command is used by health checks; 1 is TCP.
    if !(proto == 0 && command == 0 || proto == 1) {
        bail!(
            "the proxy protocol implementation doesn't support proto {proto} and command: {command}; expecting proto 1 or proto 0 with command 0"
        );
    }
    let block_len = usize::from(u16::from_be_bytes([header[14], header[15]]));
    if block_len > 2048 {
        bail!("too big proxy protocol block length: {block_len}; it mustn't exceed 2048 bytes");
    }
    let mut block = vec![0; block_len];
    r.read_exact(&mut block)
        .with_context(|| format!("cannot read proxy protocol block with the length {block_len} bytes"))?;
    let port = |at: usize| u16::from_be_bytes([block[at], block[at + 1]]);
    match command {
        0 => Ok(None),
        1 => match family {
            1 => {
                if block.len() < 12 {
                    bail!(
                        "cannot read ipv4 address from proxy protocol block with the length {block_len} bytes; expected at least 12 bytes"
                    );
                }
                let ip = Ipv4Addr::new(block[0], block[1], block[2], block[3]);
                Ok(Some(SocketAddr::new(IpAddr::V4(ip), port(8))))
            }
            2 => {
                if block.len() < 36 {
                    bail!(
                        "cannot read ipv6 address from proxy protocol block with the length {block_len} bytes; expected at least 36 bytes"
                    );
                }
                let mut ip = [0u8; 16];
                ip.copy_from_slice(&block[..16]);
                Ok(Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(ip)), port(32))))
            }
            _ => bail!(
                "the proxy protocol implementation doesn't support protocol family {family}; supported values: 1, 2"
            ),
        },
        _ => bail!("the proxy protocol implementation doesn't support command {command}; supported values: 0, 1"),
    }
}

/// A connection which consumes the proxy protocol header before the first read.
pub struct ProxyProtocolConn<S> {
    inner: S,
    peer: SocketAddr,
    state: Option<Result<SocketAddr, (io::ErrorKind, String)>>,
}

impl<S: Read> ProxyProtocolConn<S> {
    /// `peer` is the address of the connection itself.
    pub fn new(inner: S, peer: SocketAddr) -> Self {
        Self { inner, peer, state: None }
    }

    fn init(&mut self) -> &Result<SocketAddr, (io::ErrorKind, String)> {
        let (inner, peer) = (&mut self.inner, self.peer);
        self.state.get_or_insert_with(|| match read_proxy_proto(inner) {
            Ok(addr) => Ok(addr.unwrap_or(peer)),
            Err(err) => {
                let io_err = err.downcast_ref::<io::Error>();
                let kind = io_err.map_or(io::ErrorKind::InvalidData, io::Error::kind);
                if kind != io::ErrorKind::UnexpectedEof {
                    static THROTTLER: LazyLock<Arc<LogThrottler>> =
                        LazyLock::new(|| logger::with_throttler("proxyProtocolReadError", Duration::from_secs(5)));
                    esm_runtime::throttled_errorf!(
                        THROTTLER,
                        "cannot read proxy proto conn for TCP addr \"{}\": {:#}",
                        peer,
                        err
                    );
                }
                Err((kind, format!("{err:#}")))
            }
        })
    }

    /// The address announced by the proxy, or the peer address if the header is broken.
    pub fn remote_addr(&mut self) -> SocketAddr {
        let peer = self.peer;
        self.init().as_ref().copied().unwrap_or(peer)
    }
}

impl<S: Read> Read for ProxyProtocolConn<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Err((kind, msg)) = self.init() {
            return Err(io::Error::new(*kind, msg.clone()));
        }
        self.inner.read(buf)
    }
}

impl<S: Write> Write for ProxyProtocolConn<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl<S: Stream> Stream for ProxyProtocolConn<S> {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.inner.set_read_timeout(timeout)
    }
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.inner.set_write_timeout(timeout)
    }
    fn raw_fd(&self) -> RawFd {
        self.inner.raw_fd()
    }
}

#[cfg(test)]
mod tests {
    use std::net::{TcpListener, TcpStream};

    use super::*;

    #[test]
    fn parse_proxy_protocol_success() {
        let f = |body: &[u8], want_tail: &[u8], want_addr: Option<SocketAddr>| {
            let mut r = body;
            assert_eq!(read_proxy_proto(&mut r).unwrap(), want_addr);
            assert_eq!(r, want_tail);
        };
        // LOCAL addr
        f(
            &[
                0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x20, 0x11, 0x00, 0x0C, 0x7F,
                0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 80, 0, 0,
            ],
            b"",
            None,
        );
        // ipv4
        f(
            &[
                0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x21, 0x11, 0x00, 0x0C,
                // ip data srcid,dstip,srcport,dstport
                0x7F, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 80, 0, 0,
            ],
            b"",
            Some("127.0.0.1:80".parse().unwrap()),
        );
        // ipv4 with payload
        f(
            &[
                0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x21, 0x11, 0x00, 0x0C,
                // ip data
                0x7F, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 80, 0, 0, // some payload
                0x7F, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 80, 0, 0,
            ],
            &[0x7F, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 80, 0, 0],
            Some("127.0.0.1:80".parse().unwrap()),
        );
        // ipv6
        f(
            &[
                0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x21, 0x21, 0x00, 0x24,
                // src and dst ipv6
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
                // ports
                0, 80, 0, 0,
            ],
            b"",
            Some("[::1]:80".parse().unwrap()),
        );
    }

    #[test]
    fn parse_proxy_protocol_fail() {
        let f = |body: &[u8]| {
            let mut r = body;
            assert!(read_proxy_proto(&mut r).is_err(), "expected error at input {body:?}");
        };
        // too short protocol prefix
        f(&[0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A]);
        // broken protocol prefix
        f(&[0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x21]);
        // invalid header
        f(&[0x0D, 0x1A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x21, 0x11, 0x00, 0x0C]);
        // invalid version
        f(&[0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x31, 0x11, 0x00, 0x0C]);
        // too long block
        f(&[0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x21, 0x11, 0xff, 0x0C]);
        // missing bytes in address
        f(&[
            0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x21, 0x11, 0x00, 0x0C,
            // ip data srcid,dstip,srcport
            0x7F, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 80,
        ]);
        // too short address length
        f(&[
            0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x21, 0x11, 0x00, 0x08, 0x7F, 0x00,
            0x00, 0x01, 0, 0, 0, 0,
        ]);
        // unsupported family
        f(&[
            0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x21, 0x31, 0x00, 0x0C, 0x7F, 0x00,
            0x00, 0x01, 0, 0, 0, 0, 0, 80, 0, 0,
        ]);
        // unsupported command
        f(&[
            0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x22, 0x11, 0x00, 0x0C, 0x7F, 0x00,
            0x00, 0x01, 0, 0, 0, 0, 0, 80, 0, 0,
        ]);
        // mismatch ipv6 and ipv4
        f(&[
            0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x21, 0x21, 0x00, 0x0C,
            // ip data srcid,dstip,srcport
            0x7F, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 80, 0, 0,
        ]);
        // ipv4 udp isn't supported
        f(&[
            0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x21, 0x12, 0x00, 0x0C,
            // ip data srcid,dstip,srcport,dstport
            0x7F, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 80, 0, 0,
        ]);
        // ipv6 udp isn't supported
        f(&[
            0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x21, 0x22, 0x00, 0x24,
            // src and dst ipv6
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, // ports
            0, 80, 0, 0,
        ]);
    }

    #[test]
    fn parse_proxy_protocol_i_pv6_does_not_alias_pool() {
        let header = |last: u8| {
            [
                0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, 0x21, 0x21, 0x00, 0x24, //
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, last, //
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, //
                0, 80, 0, 0,
            ]
        };
        let got = read_proxy_proto(&mut &header(1)[..]).unwrap();
        read_proxy_proto(&mut &header(2)[..]).unwrap();
        assert_eq!(got, Some("[::1]:80".parse().unwrap()));
    }

    fn pipe() -> (TcpStream, TcpStream) {
        let ln = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(ln.local_addr().unwrap()).unwrap();
        (ln.accept().unwrap().0, client)
    }

    #[test]
    fn proxy_protocol_conn_read_write_successful() {
        let (server, mut client) = pipe();
        let peer = server.peer_addr().unwrap();
        let mut ppc = ProxyProtocolConn::new(server, peer);
        let expected_data = b"Hello, World!";

        // Send proxy protocol header and test data from client
        let proxy_header = [
            0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A, // signature
            0x21, // version 2
            0x11, // family IPv4
            0x00, 0x0C, // length: 12 bytes (IPv4 + ports)
            192, 168, 1, 100, // source IP
            10, 0, 0, 1, // destination IP
            0x1F, 0x90, // source port 8080
            0x00, 0x50, // destination port 80
        ];
        client.write_all(&proxy_header).unwrap();
        client.write_all(expected_data).unwrap();

        let mut actual = [0; 13];
        ppc.read_exact(&mut actual).unwrap();
        assert_eq!(&actual, expected_data);
        assert_eq!(ppc.remote_addr(), "192.168.1.100:8080".parse().unwrap());
    }

    #[test]
    fn proxy_protocol_conn_read_write_failure() {
        let (server, mut client) = pipe();
        let peer = server.peer_addr().unwrap();
        let mut ppc = ProxyProtocolConn::new(server, peer);
        client.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();

        let err = ppc.read(&mut [0; 100]).unwrap_err();
        assert!(err.to_string().starts_with("unexpected proxy protocol header"), "{err}");
        // Should return original remote address on error
        assert_eq!(ppc.remote_addr(), peer);
    }
}
