//! The routes of the Graphite APIs, whose handlers are in `esm-graphite`.
use std::sync::Arc;

use anyhow::Result;
use esm_graphite::graphite::{self, Deadline, GraphiteStorage};
use esm_http::httpserver::{Request, ResponseWriter};
use esm_runtime::metrics::Counter;

use super::limiter::record_request_error;
use crate::netstorage::NetStorage;
use crate::prometheus::{StartTime, with_cancel};

/// A handler of `esm-graphite`.
type Handler = fn(&Arc<dyn GraphiteStorage>, &Deadline, i64, &mut ResponseWriter, &mut Request) -> Result<()>;

/// A copy of the parsed request, without the connection.
fn copy_request(r: &mut Request) -> Option<Request> {
    let mut copy = Request::new("GET", "/").ok()?;
    r.parse_form().ok()?;
    let body = r.post_form().encode();
    copy.method.clone_from(&r.method);
    copy.url = r.url.clone();
    copy.request_uri.clone_from(&r.request_uri);
    copy.headers = r.headers.clone();
    copy.host.clone_from(&r.host);
    copy.remote_addr.clone_from(&r.remote_addr);
    if !body.is_empty() {
        copy.headers.set("Content-Type", "application/x-www-form-urlencoded");
        copy = copy.with_body(body);
    }
    Some(copy)
}

/// Runs the handler, canceling its queries if the client disconnects.
pub(super) fn run<T>(r: &mut Request, start: StartTime, f: impl FnOnce(&Deadline, &mut Request) -> T) -> T {
    let deadline = graphite::query_deadline(r, start.nanos);
    // The request is lent to the thread watching the client, so the handler gets a copy of it.
    match copy_request(r) {
        Some(mut copy) => with_cancel(r, &deadline, || f(&deadline, &mut copy)),
        None => f(&deadline, r),
    }
}

/// Handles a route of the Graphite APIs. Returns false for other paths.
pub(super) fn route(path: &str) -> Option<(Handler, bool, &'static Counter, &'static Counter)> {
    use super::counters as c;
    let route: (Handler, bool, &'static Counter, &'static Counter) = match path {
        "/metrics/find" | "/metrics/find/" => {
            (graphite::metrics_find_handler, true, &c::GRAPHITE_METRICS_FIND_REQUESTS, &c::GRAPHITE_METRICS_FIND_ERRORS)
        }
        "/metrics/expand" | "/metrics/expand/" => (
            graphite::metrics_expand_handler,
            true,
            &c::GRAPHITE_METRICS_EXPAND_REQUESTS,
            &c::GRAPHITE_METRICS_EXPAND_ERRORS,
        ),
        "/metrics/index.json" | "/metrics/index.json/" => (
            graphite::metrics_index_handler,
            true,
            &c::GRAPHITE_METRICS_INDEX_REQUESTS,
            &c::GRAPHITE_METRICS_INDEX_ERRORS,
        ),
        "/tags" => (graphite::tags_handler, false, &c::GRAPHITE_TAGS_REQUESTS, &c::GRAPHITE_TAGS_ERRORS),
        "/tags/findSeries" => (
            graphite::tags_find_series_handler,
            false,
            &c::GRAPHITE_TAGS_FIND_SERIES_REQUESTS,
            &c::GRAPHITE_TAGS_FIND_SERIES_ERRORS,
        ),
        "/tags/autoComplete/tags" => (
            graphite::tags_auto_complete_tags_handler,
            true,
            &c::GRAPHITE_TAGS_AUTO_COMPLETE_TAGS_REQUESTS,
            &c::GRAPHITE_TAGS_AUTO_COMPLETE_TAGS_ERRORS,
        ),
        "/tags/autoComplete/values" => (
            graphite::tags_auto_complete_values_handler,
            true,
            &c::GRAPHITE_TAGS_AUTO_COMPLETE_VALUES_REQUESTS,
            &c::GRAPHITE_TAGS_AUTO_COMPLETE_VALUES_ERRORS,
        ),
        _ => return None,
    };
    Some(route)
}

/// Runs the handler of a route, counting and sending its error.
pub(super) fn serve(
    ns: &Arc<NetStorage>,
    start: StartTime,
    w: &mut ResponseWriter,
    r: &mut Request,
    handler: Handler,
    errors: &Counter,
) {
    let storage: Arc<dyn GraphiteStorage> = ns.clone();
    if let Err(err) = run(r, start, |deadline, r| handler(&storage, deadline, start.nanos, w, r)) {
        record_request_error(r, &err, errors);
        esm_http::httpserver::send_error(w, &err);
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::net::TcpStream;
    use std::time::Duration;

    use esm_http::httpserver::{self, ServeOptions};

    use super::*;

    #[test]
    fn cancels_the_deadline_when_the_client_disconnects() {
        let (started_tx, started) = crossbeam_channel::bounded(1);
        let (canceled_tx, canceled) = crossbeam_channel::bounded(1);
        let handler = httpserver::handler(move |_, r| {
            run(r, StartTime::now(), |deadline, r| {
                // The handler gets the args while the request itself is watched.
                let _ = started_tx.send(r.form_value("target").to_owned());
                while !deadline.is_done() {
                    std::thread::sleep(Duration::from_millis(10));
                }
                let _ = canceled_tx.send(deadline.exceeded());
            });
            true
        });
        let addrs = vec!["127.0.0.1:0".to_owned()];
        httpserver::serve(&addrs, handler, ServeOptions::default());
        let mut conn = TcpStream::connect(httpserver::local_addr(&addrs[0]).unwrap()).unwrap();
        write!(conn, "GET /render?target=a.b HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
        assert_eq!(started.recv_timeout(Duration::from_secs(5)).unwrap(), "a.b");
        drop(conn);
        let exceeded = canceled.recv_timeout(Duration::from_secs(5)).expect("the deadline wasn't canceled");
        assert!(!exceeded, "the deadline must be canceled rather than exceeded");
        httpserver::stop(&addrs).unwrap();
    }

    #[test]
    fn copies_the_args_of_a_request() {
        let mut r = Request::new("POST", "/tags/delSeries?path=c&format=json")
            .unwrap()
            .with_header("Content-Type", "application/x-www-form-urlencoded")
            .with_body("path=a&path=b%26");
        let mut copy = copy_request(&mut r).unwrap();
        assert_eq!(copy.path(), "/tags/delSeries");
        assert_eq!(copy.form(), r.form());
        assert_eq!(copy.post_form(), r.post_form());
        assert_eq!(copy.form_value("format"), "json");
    }
}
