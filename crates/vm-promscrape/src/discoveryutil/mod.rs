//! `lib/promscrape/discoveryutil`: what the service discovery mechanisms share.
mod client;
mod config_map;
mod util;

pub use client::{
    BLOCKING_CLIENT_READ_TIMEOUT, Client, Context, DEFAULT_CLIENT_READ_TIMEOUT, HttpClient, RequestCallback,
    ResponseCallback, get_http_client,
};
pub(crate) use client::{Sockets, dial_func};
pub use config_map::ConfigMap;
#[cfg(test)]
pub use util::test_equal_labelss;
pub use util::{add_tags_to_labels, escape_ipv6_host, is_ipv6_host, join_host_port, sanitize_label_name};

#[cfg(test)]
mod tests;
