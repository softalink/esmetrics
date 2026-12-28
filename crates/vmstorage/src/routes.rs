//! The HTTP endpoints which only the cluster version has, and the routing of the other ones.
use std::io::Write;

use anyhow::Context;
use vm_http::auth::Token;
use vm_http::httpserver::{Request, ResponseWriter, errorf, parse_path_and_headers};
use vm_protocol::protoparser::protoparserutil::handle_vm_proto_server_handshake;
use vm_runtime::counter;
use vm_runtime::gofmt::Quoted;

use crate::product_flags::ENABLE_INGESTION_API;
use crate::promremotewrite;
use crate::vmstorage::VMStorage;

counter!(
    PROMETHEUS_WRITE_REQUESTS,
    r#"vm_http_requests_total{path="/insert/{}/prometheus/", protocol="promremotewrite"}"#
);
counter!(
    PROMETHEUS_WRITE_ERRORS,
    r#"vm_http_request_errors_total{path="/insert/{}/prometheus/", protocol="promremotewrite"}"#
);

const INDEX: &str = "vmstorage - a component of VictoriaMetrics cluster<br/>
\t\t\t<a href=\"https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/\">docs</a><br>
";

/// Whether the handler of the path verifies the corresponding `-*AuthKey` flag on its own.
pub(crate) fn is_auth_key_protected_path(r: &Request) -> bool {
    matches!(
        r.path(),
        "/internal/force_merge"
            | "/internal/force_flush"
            | "/internal/log_new_series"
            | "/snapshot/create"
            | "/snapshot/list"
            | "/snapshot/delete"
            | "/snapshot/delete_all"
    )
}

/// Serves a request. Returns false if the path is unknown.
pub(crate) fn handle(vms: &VMStorage, w: &mut ResponseWriter, r: &mut Request) -> bool {
    if r.path() == "/" {
        if r.method != "GET" {
            return false;
        }
        w.set_header("Content-Type", "text/html; charset=utf-8");
        // An error means that the client is gone.
        let _ = w.write_all(INDEX.as_bytes());
        return true;
    }
    (*ENABLE_INGESTION_API.get() && insert(vms, w, r)) || vms.request_handler(w, r)
}

/// Serves the ingestion APIs.
fn insert(vms: &VMStorage, w: &mut ResponseWriter, r: &mut Request) -> bool {
    let path =
        parse_path_and_headers(r.path(), &r.headers).with_context(|| format!("cannot parse path {}", Quoted(r.path())));
    let path = match path {
        Ok(path) => path,
        Err(e) => {
            errorf(w, r, &e);
            return true;
        }
    };
    let is_write = matches!(
        path.suffix.as_str(),
        "prometheus/" | "prometheus" | "prometheus/api/v1/write" | "prometheus/api/v1/push"
    );
    if path.prefix != "insert" || !is_write {
        return false;
    }
    let version = r.query().get("get_vm_proto_version").to_owned();
    if let Some(body) = handle_vm_proto_server_handshake(&version) {
        let _ = w.write_all(body.as_bytes());
        return true;
    }
    let token = Token::new_possible_multitenant(&path.auth_token).context("auth error");
    let at = match token {
        Ok(at) => at,
        Err(e) => {
            errorf(w, r, &e);
            return true;
        }
    };
    PROMETHEUS_WRITE_REQUESTS.inc();
    match promremotewrite::insert_handler(vms, at, r) {
        Ok(()) => w.write_header(204),
        Err(e) => {
            PROMETHEUS_WRITE_ERRORS.inc();
            errorf(w, r, &e);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use vm_storage::storage::{OpenOptions, Storage};

    use super::*;

    #[test]
    fn errors_of_the_ingestion_api() {
        let dir = tempfile::tempdir().unwrap();
        let vms = VMStorage::new(Storage::must_open(dir.path(), OpenOptions::default()), 1);
        for (path, want) in [
            (
                "/insert/a:b/prometheus/api/v1/write",
                r#"auth error: cannot parse authToken "a:b": cannot parse accountID from "a": strconv.ParseUint: parsing "a": invalid syntax"#,
            ),
            (
                "/insert/1:2:3/prometheus",
                r#"auth error: cannot parse authToken "1:2:3": unexpected number of items in authToken "1:2:3"; got 3; want 1 or 2"#,
            ),
        ] {
            let mut w = ResponseWriter::recorder();
            assert!(insert(&vms, &mut w, &mut Request::new("POST", path).unwrap()));
            let body = String::from_utf8_lossy(w.body()).into_owned();
            assert_eq!((w.status(), body.trim_end()), (400, want));
        }
        vms.stop();
    }
}
