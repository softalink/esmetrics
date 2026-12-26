//! `lib/proxy`.
mod dial;

pub(crate) use dial::{http_connect, proxy_from_environment, socks5_handshake};
