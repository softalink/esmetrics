//! The queries being executed, shown at `/api/v1/status/active_queries` (`active_queries.go`).
use std::collections::HashMap;
use std::fmt::Write;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

use esm_runtime::clock;
use esm_util::stringsutil::json_string;
use parking_lot::Mutex;

use crate::product::{QueryOwner, Tenant};
use crate::promql::eval_config::EvalConfig;

#[derive(Clone)]
struct ActiveQueryEntry {
    owner: QueryOwner,
    start: i64,
    end: i64,
    step: i64,
    qid: u64,
    quoted_remote_addr: String,
    q: String,
    start_nanos: i64,
}

static ACTIVE_QUERIES: LazyLock<Mutex<HashMap<u64, ActiveQueryEntry>>> = LazyLock::new(Mutex::default);

static NEXT_ACTIVE_QUERY_ID: LazyLock<AtomicU64> = LazyLock::new(|| AtomicU64::new(clock::now_nanos() as u64));

/// Removes the query from the active ones when dropped.
pub struct ActiveQuery(u64);

impl Drop for ActiveQuery {
    fn drop(&mut self) {
        ACTIVE_QUERIES.lock().remove(&self.0);
    }
}

/// Registers the query `q` as active until the result is dropped.
pub fn add(ec: &EvalConfig, q: &str) -> ActiveQuery {
    let qid = NEXT_ACTIVE_QUERY_ID.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    let entry = ActiveQueryEntry {
        owner: ec.tenants.owner(),
        start: ec.start,
        end: ec.end,
        step: ec.step,
        qid,
        quoted_remote_addr: ec.quoted_remote_addr.clone(),
        q: q.to_owned(),
        start_nanos: clock::monotonic_nanos(),
    };
    ACTIVE_QUERIES.lock().insert(qid, entry);
    ActiveQuery(qid)
}

/// Writes the response of `/api/v1/status/active_queries`, which is `application/json`. Only the queries of `tenant` are written, if it
/// is set.
pub fn write_active_queries_json(w: &mut String, tenant: Option<Tenant>) {
    let mut entries: Vec<ActiveQueryEntry> = ACTIVE_QUERIES.lock().values().cloned().collect();
    entries.retain(|e| tenant.is_none_or(|t| e.owner.is(t)));
    entries.sort_by_key(|e| (e.start_nanos, e.qid));
    let now = clock::monotonic_nanos();
    w.push_str(r#"{"status":"ok","data":["#);
    for (i, e) in entries.iter().enumerate() {
        if i > 0 {
            w.push(',');
        }
        let d = (now - e.start_nanos) as f64 / 1e9;
        let (ids, end) = e.owner.active_query_fields();
        // Writing to a String cannot fail.
        let _ = write!(
            w,
            r#"{{"duration":"{d:.3}s","id":"{:016X}","remote_addr":{},{ids}"query":{},"start":{},"end":{},"step":{}{end}}}"#,
            e.qid,
            e.quoted_remote_addr,
            json_string(&e.q),
            e.start,
            e.end,
            e.step
        );
    }
    w.push_str("]}");
}
