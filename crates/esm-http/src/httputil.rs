//! `lib/httputil`: query argument parsing and client transports.
mod args;
mod transport_lb;

use std::sync::Arc;

pub use args::{
    check_url, get_bool, get_duration, get_int, get_query_arg_or_header, get_query_arg_or_header_array, get_time,
};
pub use transport_lb::new_load_balancer_transport;

use crate::client::Transport;
use crate::netutil;

/// A transport whose connections are counted by the `<metrics_prefix>_*` metrics and
/// which resolves `srv+` hosts. Its settings may be changed before the first use.
///
/// HTTP/2 isn't supported. Go enables it for Kubernetes discovery with `-promscrape.kubernetes.useHTTP2Client`;
/// that flag only logs a warning here.
pub fn new_transport(metrics_prefix: &str) -> Transport {
    let mut transport = Transport::default();
    transport.dial = netutil::new_stat_dial_func(metrics_prefix, Arc::new(netutil::dial_maybe_srv));
    transport
}
