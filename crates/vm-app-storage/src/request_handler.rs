//! The HTTP endpoints of the storage.
use std::io::Write;
use std::sync::Arc;

use crossbeam_channel::TryRecvError;
use vm_http::httpserver::{Request, ResponseWriter, check_auth_flag, check_csrf};
use vm_runtime::gofmt::Quoted;
use vm_runtime::{clock, counter, errorf, infof, panicf};
use vm_util::fasttime;
use vm_util::stringsutil::json_string;

use crate::flags::{FORCE_FLUSH_AUTH_KEY, FORCE_MERGE_AUTH_KEY, LOG_NEW_SERIES_AUTH_KEY, SNAPSHOT_AUTH_KEY};
use crate::time_format::{format_seconds_duration, format_unix_local};
use crate::vmstorage::VMStorage;

counter!(ACTIVE_FORCE_MERGES, "vm_active_force_merges");
counter!(SNAPSHOTS_CREATE_TOTAL, r#"vm_http_requests_total{path="/snapshot/create"}"#);
counter!(SNAPSHOTS_LIST_TOTAL, r#"vm_http_requests_total{path="/snapshot/list"}"#);
counter!(SNAPSHOTS_DELETE_TOTAL, r#"vm_http_requests_total{path="/snapshot/delete"}"#);
counter!(SNAPSHOTS_DELETE_ERRORS_TOTAL, r#"vm_http_request_errors_total{path="/snapshot/delete"}"#);
counter!(SNAPSHOTS_DELETE_ALL_TOTAL, r#"vm_http_requests_total{path="/snapshot/delete_all"}"#);
counter!(SNAPSHOTS_DELETE_ALL_ERRORS_TOTAL, r#"vm_http_request_errors_total{path="/snapshot/delete_all"}"#);

/// Handles the requests to the storage. Returns false for other paths.
pub fn request_handler(w: &mut ResponseWriter, r: &mut Request) -> bool {
    crate::storage().request_handler(w, r)
}

/// Writes the body of a response. A failure means the client has gone, so nobody can be told.
fn reply(w: &mut ResponseWriter, body: std::fmt::Arguments<'_>) {
    let _ = w.write_fmt(body);
}

fn json_response_error(w: &mut ResponseWriter, err: &str) {
    errorf!("{}", err);
    w.write_header(500);
    reply(w, format_args!(r#"{{"status":"error","msg":{}}}"#, json_string(err)));
}

impl VMStorage {
    /// See [`request_handler`].
    pub fn request_handler(&self, w: &mut ResponseWriter, r: &mut Request) -> bool {
        let _wg = self.enter();

        match r.path() {
            "/internal/force_merge" => {
                if check_auth_flag(w, r, FORCE_MERGE_AUTH_KEY.get()) && check_csrf(w, r) {
                    self.start_force_merge(r.form_value("partition_prefix").to_owned());
                }
                return true;
            }
            "/internal/force_flush" => {
                if check_auth_flag(w, r, FORCE_FLUSH_AUTH_KEY.get()) && check_csrf(w, r) {
                    infof!("flushing storage to make pending data available for reading");
                    self.s.debug_flush();
                }
                return true;
            }
            "/internal/log_new_series" => {
                if check_auth_flag(w, r, LOG_NEW_SERIES_AUTH_KEY.get()) && check_csrf(w, r) {
                    self.log_new_series(w, r);
                }
                return true;
            }
            _ => {}
        }
        // The Prometheus API, see https://prometheus.io/docs/prometheus/latest/querying/api/#snapshot
        let prometheus_compatible = r.path() == "/api/v1/admin/tsdb/snapshot";
        let path = if prometheus_compatible { "/snapshot/create" } else { r.path() };
        let Some(action) = path.strip_prefix("/snapshot/").map(str::to_owned) else { return false };
        if !check_auth_flag(w, r, SNAPSHOT_AUTH_KEY.get()) {
            return true;
        }
        match action.as_str() {
            "create" => {
                if check_csrf(w, r) {
                    self.create_snapshot(w, r, prometheus_compatible);
                }
            }
            "list" => self.list_snapshots(w),
            "delete" => {
                if check_csrf(w, r) {
                    self.delete_snapshot(w, r);
                }
            }
            "delete_all" => {
                if check_csrf(w, r) {
                    self.delete_all_snapshots(w);
                }
            }
            _ => return false,
        }
        true
    }

    fn start_force_merge(&self, partition_prefix: String) {
        let s = Arc::clone(&self.s);
        let merge = std::thread::Builder::new().name("force-merge".to_owned()).spawn(move || {
            ACTIVE_FORCE_MERGES.inc();
            let prefix = Quoted(&partition_prefix);
            infof!("forced merge for partition_prefix={} has been started", prefix);
            let start = clock::monotonic_nanos();
            match s.force_merge_partitions(&partition_prefix) {
                Ok(()) => infof!(
                    "forced merge for partition_prefix={} has been successfully finished in {:.3} seconds",
                    prefix,
                    (clock::monotonic_nanos() - start) as f64 / 1e9
                ),
                Err(e) => errorf!("error in forced merge for partition_prefix={}: {:#}", prefix, e),
            }
            ACTIVE_FORCE_MERGES.dec();
        });
        if let Err(e) = merge {
            panicf!("FATAL: cannot start a forced merge: {}", e);
        }
    }

    fn log_new_series(&self, w: &mut ResponseWriter, r: &mut Request) {
        let mut seconds = 60i64;
        let arg = r.form_value("seconds");
        if !arg.is_empty() {
            seconds = match arg.parse() {
                Ok(n) => n,
                Err(e) => {
                    use std::num::IntErrorKind::{NegOverflow, PosOverflow};
                    let e: std::num::ParseIntError = e;
                    let reason = match e.kind() {
                        PosOverflow | NegOverflow => "value out of range",
                        _ => "invalid syntax",
                    };
                    let err = format!(
                        "cannot parse `seconds` arg {arg}: strconv.Atoi: parsing {arg}: {reason}",
                        arg = Quoted(arg)
                    );
                    // Go logs the error twice.
                    errorf!("{}", err);
                    json_response_error(w, &err);
                    return;
                }
            };
        }
        infof!(
            "enabling logging of new series for the next {}. This may increase resource usage during this period.",
            format_seconds_duration(seconds)
        );
        let end_time = fasttime::unix_timestamp().wrapping_add_signed(seconds);
        self.s.set_log_new_series_until(end_time);
        let end_time = format_unix_local(end_time as i64);
        reply(w, format_args!(r#"{{"status":"success","data":{{"logEndTime":{}}}}}"#, Quoted(&end_time)));
    }

    fn create_snapshot(&self, w: &mut ResponseWriter, r: &Request, prometheus_compatible: bool) {
        SNAPSHOTS_CREATE_TOTAL.inc();
        w.set_header("Content-Type", "application/json");
        // A request cannot be shared between threads, so only the shutdown of the server cancels
        // the snapshot, and not the disconnect of the client.
        let canceled = r.cancel_channel();
        let check_canceled = move || match canceled.try_recv() {
            Err(TryRecvError::Disconnected) => Err(anyhow::anyhow!("context canceled")),
            _ => Ok(()),
        };
        // The storage logs the error.
        let Ok(name) = self.s.create_snapshot(&check_canceled) else { return };
        let name = json_string(&name);
        if prometheus_compatible {
            reply(w, format_args!(r#"{{"status":"success","data":{{"name":{name}}}}}"#));
        } else {
            reply(w, format_args!(r#"{{"status":"ok","snapshot":{name}}}"#));
        }
    }

    fn list_snapshots(&self, w: &mut ResponseWriter) {
        SNAPSHOTS_LIST_TOTAL.inc();
        w.set_header("Content-Type", "application/json");
        let snapshots = self.s.must_list_snapshots();
        let names: Vec<_> = snapshots.iter().map(|name| format!("\n{}", Quoted(name))).collect();
        let end = if names.is_empty() { "" } else { "\n" };
        reply(w, format_args!(r#"{{"status":"ok","snapshots":[{}{end}]}}"#, names.join(",")));
    }

    fn delete_snapshot(&self, w: &mut ResponseWriter, r: &mut Request) {
        SNAPSHOTS_DELETE_TOTAL.inc();
        w.set_header("Content-Type", "application/json");
        let name = r.form_value("snapshot");
        let result = if self.s.must_list_snapshots().iter().any(|n| n == name) {
            self.s.delete_snapshot(name).map_err(|e| format!("cannot delete snapshot {}: {e:#}", Quoted(name)))
        } else {
            Err(format!("cannot find snapshot {}", Quoted(name)))
        };
        match result {
            Ok(()) => reply(w, format_args!(r#"{{"status":"ok"}}"#)),
            Err(e) => {
                json_response_error(w, &e);
                SNAPSHOTS_DELETE_ERRORS_TOTAL.inc();
            }
        }
    }

    fn delete_all_snapshots(&self, w: &mut ResponseWriter) {
        SNAPSHOTS_DELETE_ALL_TOTAL.inc();
        w.set_header("Content-Type", "application/json");
        for name in self.s.must_list_snapshots() {
            if let Err(e) = self.s.delete_snapshot(&name) {
                json_response_error(w, &format!("cannot delete snapshot {}: {e:#}", Quoted(&name)));
                SNAPSHOTS_DELETE_ALL_ERRORS_TOTAL.inc();
                return;
            }
        }
        reply(w, format_args!(r#"{{"status":"ok"}}"#));
    }
}
