//! The client configured with flags.
use std::sync::Arc;

use anyhow::{Context as _, Result};
use esm_http::httputil::check_url;
use esm_runtime::flagutil::register_secret_flag;
use esm_util::contextutil::Context;

use super::flags::*;
use super::{Client, Config};
use crate::esmalertutil::client_flags;

/// Must be called before the logger is initialized.
pub fn init_secret_flags() {
    if !SHOW_REMOTE_WRITE_URL.get() {
        register_secret_flag("remoteWrite.url");
    }
    register_secret_flag("remoteWrite.headers");
}

/// Creates the client from the flags; `None` without `-remoteWrite.url`.
pub fn init(ctx: &Context) -> Result<Option<Client>> {
    let addr = ADDR.get();
    if addr.is_empty() {
        return Ok(None);
    }
    check_url(&addr).context("invalid -remoteWrite.url")?;
    let flags = client_flags!("remoteWrite");
    let mut transport = flags.new_transport(&addr, "vmalert_remotewrite")?;
    transport.idle_conn_timeout = IDLE_CONNECTION_TIMEOUT.get();
    let size = |n: i64| usize::try_from(n).unwrap_or(0);
    let config = Config {
        auth_cfg: Some(Arc::new(flags.auth_config()?)),
        concurrency: size(CONCURRENCY.get()),
        max_queue_size: size(MAX_QUEUE_SIZE.get()),
        max_batch_size: size(MAX_BATCH_SIZE.get()),
        flush_interval: FLUSH_INTERVAL.get(),
        transport: Some(transport),
        addr,
    };
    Client::new(ctx, config).map(Some)
}
