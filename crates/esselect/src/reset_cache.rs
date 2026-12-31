//! `/internal/resetRollupResultCache`: resetting the rollup result cache of this node and of the ones given by `-selectNode`.
use std::time::Duration;

use anyhow::{Result, ensure};
use esm_http::client::{Client, Request};
use esm_http::httputil;
use esm_http::netutil::normalize_addr;
use esm_http::url::Values;
use esm_promql::promql::rollup_result_cache::reset_rollup_result_cache;
use esm_runtime::flagutil::ArrayString;
use esm_runtime::gofmt::Quoted;
use esm_runtime::{counter, errorf, fatalf, flag, warnf};

use crate::product::RESET_CACHE_AUTH_KEY;

flag!(SELECT_NODES: ArrayString, "selectNode", ArrayString::default(),
    "A list of esselect node addresses to propagate the '/internal/resetRollupResultCache?propagate=1' call. \
     If either this flag or the 'propagate=1' query parameter is missing, the cache must be purged on each esselect instance individually.\
     Comma-separated addresses of esselect nodes; usage: -selectNode=esselect-host1,...,esselect-hostN");

counter!(RESET_ERRORS, "vm_reset_rollup_result_cache_errors_total");
counter!(RESET_CALLS, "vm_reset_rollup_result_cache_calls_total");

const DEFAULT_PORT: u16 = 8481;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// Handles the request after its `authKey` has been checked.
pub(crate) fn handle(r: &mut esm_http::httpserver::Request) {
    // The request isn't passed on without this arg, so nodes which list each other don't send it around forever.
    if httputil::get_bool(r, "propagate") {
        reset_and_propagate();
    } else {
        reset();
    }
}

/// Makes the cached results unreachable on all the nodes, since they may contain the deleted series.
pub(crate) fn reset_caches_after_delete() {
    reset_and_propagate();
}

fn reset() {
    RESET_CALLS.inc();
    reset_rollup_result_cache();
}

fn reset_and_propagate() {
    // The local cache is reset even if there are no other nodes.
    reset();
    let nodes = SELECT_NODES.get();
    if nodes.is_empty() {
        warnf!(
            "missing -selectNode flag, cache reset request wont be propagated to the other esselect nodes.\
             This can be fixed by enumerating all the esselect node addresses in `-selectNode` command line flag.  \
             For example: -selectNode=select-addr-1:8481,select-addr-2:8481"
        );
        return;
    }
    // The key is usually the same on all the nodes. It is sent in the body, so it doesn't show up in URLs.
    let auth_key = RESET_CACHE_AUTH_KEY.get().get_password();
    let mut form = Values::default();
    if !auth_key.is_empty() {
        form.add("authKey", &auth_key);
    }
    let form = form.encode();
    let client = Client { timeout: Some(REQUEST_TIMEOUT), ..Client::default() };
    for node in nodes.iter() {
        let addr = normalize_addr(node, DEFAULT_PORT)
            .unwrap_or_else(|e| fatalf!("cannot normalize -selectNode={}: {:#}", Quoted(node), e));
        let url = format!("http://{addr}/internal/resetRollupResultCache");
        if let Err(e) = send(&client, &url, &form) {
            errorf!("error when accessing {}: {:#}", Quoted(&url), e);
            RESET_ERRORS.inc();
        }
    }
}

fn send(client: &Client, url: &str, form: &str) -> Result<()> {
    let mut req = Request::new("POST", url)?.with_body(form.as_bytes().to_vec());
    req.headers.set("Content-Type", "application/x-www-form-urlencoded");
    let status = client.send(req)?.status;
    ensure!(status == 200, "unexpected status code {status}");
    Ok(())
}
