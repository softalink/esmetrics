//! The HTTP endpoints of the storage in the single-node server.
use esm_http::httpserver::{Request, ResponseWriter, check_auth_flag, check_csrf};

use crate::flags::SNAPSHOT_AUTH_KEY;
use crate::request_handler::reply;

/// Handles the requests to the storage. Returns false for other paths.
pub fn request_handler(w: &mut ResponseWriter, r: &mut Request) -> bool {
    let vms = crate::storage();
    // The Prometheus API, see https://prometheus.io/docs/prometheus/latest/querying/api/#snapshot
    if r.path() != "/api/v1/admin/tsdb/snapshot" {
        return vms.request_handler(w, r);
    }
    let _wg = vms.enter();
    if check_auth_flag(w, r, SNAPSHOT_AUTH_KEY.get())
        && check_csrf(w, r)
        && let Some(name) = vms.create_snapshot(w, r)
    {
        reply(w, format_args!(r#"{{"status":"success","data":{{"name":{name}}}}}"#));
    }
    true
}
