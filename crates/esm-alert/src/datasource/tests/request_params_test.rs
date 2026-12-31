use esm_gotemplate::time::RFC3339;
use esm_http::client::Request;

use super::super::client::DatasourceType::{self, Graphite, Prometheus, VLogs};
use super::super::client_graphite::{GRAPHITE_PATH, GRAPHITE_PREFIX};
use super::client_test::auth_cfg;
use super::*;
use crate::testutil::lock_globals;

const QUERY: &str = "up";
const VLOGS_QUERY: &str = "_time: 5m | stats count() total";
const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);

fn timestamp() -> Time {
    Time::utc_date(2001, 2, 3, 4, 5, 6, 0)
}

fn values(items: &[(&str, &str)]) -> Values {
    let mut v = Values::default();
    items.iter().for_each(|(k, value)| v.add(k, value));
    v
}

fn request(is_range: bool, c: Client) -> Request {
    // Go's test uses clients without a URL.
    let c = Client { datasource_url: "http://foo".to_owned(), ..c };
    let mut r = c.new_request(&Context::new()).unwrap();
    let ts = timestamp();
    match (c.data_source_type, is_range) {
        (Prometheus, true) => c.set_prometheus_range_req_params(&mut r, QUERY, ts, ts),
        (Prometheus, false) => c.set_prometheus_instant_req_params(&mut r, QUERY, ts),
        (Graphite, _) => c.set_graphite_req_params(&mut r, QUERY),
        (VLogs, true) => c.set_vlogs_range_req_params(&mut r, VLOGS_QUERY, ts, ts),
        (VLogs, false) => c.set_vlogs_instant_req_params(&mut r, VLOGS_QUERY, ts),
    }
    r
}

fn client(data_source_type: DatasourceType) -> Client {
    Client { data_source_type, ..Client::default() }
}

#[test]
fn request_params() {
    let _lock = lock_globals();
    check_paths();
    check_queries();
    check_query_overrides();
    check_other_types();
}

fn check_paths() {
    let path =
        |is_range, append_type_prefix, kind| request(is_range, Client { append_type_prefix, ..client(kind) }).url.path;
    // prometheus path
    assert_eq!(path(false, false, Prometheus), "/api/v1/query");
    // prometheus prefix
    assert_eq!(path(false, true, Prometheus), "/prometheus/api/v1/query");
    // prometheus range path
    assert_eq!(path(true, false, Prometheus), "/api/v1/query_range");
    // prometheus range prefix
    assert_eq!(path(true, true, Prometheus), "/prometheus/api/v1/query_range");
    // graphite path
    assert_eq!(path(false, false, Graphite), GRAPHITE_PATH);
    // graphite prefix
    assert_eq!(path(false, true, Graphite), format!("{GRAPHITE_PREFIX}{GRAPHITE_PATH}"));

    // basic auth, basic auth range
    for is_range in [false, true] {
        let r = request(is_range, Client { auth_cfg: Some(auth_cfg()), ..client(Prometheus) });
        // foo:bar
        assert_eq!(r.headers.value("Authorization"), "Basic Zm9vOmJhcg==");
    }
}

#[track_caller]
fn check_query(is_range: bool, c: Client, want: &[(&str, &str)]) {
    assert_eq!(request(is_range, c).url.raw_query, values(want).encode());
}

fn check_queries() {
    let ts = &timestamp().format(RFC3339);
    // default params
    check_query(false, client(Prometheus), &[("query", QUERY), ("time", ts)]);
    check_query(
        false,
        Client { apply_interval_as_time_filter: true, ..client(Prometheus) },
        &[("query", QUERY), ("time", ts)],
    );
    // default range params
    check_query(true, client(Prometheus), &[("query", QUERY), ("start", ts), ("end", ts)]);
    // evaluation interval
    check_query(
        false,
        Client { evaluation_interval: Duration::from_secs(15), ..client(Prometheus) },
        &[("query", QUERY), ("step", "15s"), ("time", ts)],
    );
    // step override
    check_query(
        false,
        Client { query_step: MINUTE, ..client(Prometheus) },
        &[("query", QUERY), ("step", "60s"), ("time", ts)],
    );
    // step override via querier params
    let params =
        QuerierParams { evaluation_interval: Duration::from_secs(15), query_step: HOUR, ..QuerierParams::default() };
    check_query(
        false,
        Client { query_step: MINUTE, ..client(Prometheus) }.apply_params(params),
        &[("query", QUERY), ("step", "3600s"), ("time", ts)],
    );
    // step to seconds
    check_query(
        false,
        Client { evaluation_interval: 3 * HOUR, ..client(Prometheus) },
        &[("query", QUERY), ("step", "10800s"), ("time", ts)],
    );
}

fn check_query_overrides() {
    let ts = &timestamp().format(RFC3339);
    // prometheus extra params
    check_query(
        false,
        Client { extra_params: values(&[("round_digits", "10")]), ..client(Prometheus) },
        &[("query", QUERY), ("round_digits", "10"), ("time", ts)],
    );
    // prometheus extra params range
    let extra = [("nocache", "1"), ("max_lookback", "1h")];
    check_query(
        true,
        Client { extra_params: values(&extra), ..client(Prometheus) },
        &[("query", QUERY), ("end", ts), ("start", ts), extra[0], extra[1]],
    );
    let storage = Client { extra_params: values(&[("round_digits", "10")]), ..Client::default() };
    let with_params = |query_params: &[(&str, &str)]| {
        let query_params = values(query_params);
        let data_source_type = "prometheus".to_owned();
        storage.clone().apply_params(QuerierParams { data_source_type, query_params, ..QuerierParams::default() })
    };
    // custom params overrides the original params
    check_query(false, with_params(&[("round_digits", "2")]), &[("query", QUERY), ("round_digits", "2"), ("time", ts)]);
    // allow duplicates in query params
    let labels = [("extra_labels", "env=dev"), ("extra_labels", "foo=bar")];
    check_query(
        false,
        with_params(&labels),
        &[("query", QUERY), ("round_digits", "10"), labels[0], labels[1], ("time", ts)],
    );
}

fn check_other_types() {
    let ts = &timestamp().format(RFC3339);
    let graphite = |extra: &[(&str, &str)]| {
        request(false, Client { extra_params: values(extra), ..client(Graphite) }).url.raw_query
    };
    // graphite extra params
    assert_eq!(
        graphite(&[("nocache", "1"), ("max_lookback", "1h")]),
        format!("format=json&from=-5min&max_lookback=1h&nocache=1&target={QUERY}&until=now")
    );
    // graphite extra params allows to override from
    assert_eq!(graphite(&[("from", "-10m")]), format!("format=json&from=-10m&target={QUERY}&until=now"));

    // test vlogs
    let vlogs = Client { evaluation_interval: MINUTE, ..client(VLogs) };
    check_query(false, vlogs.clone(), &[("query", VLOGS_QUERY), ("time", ts)]);
    let minute_ago = &(timestamp() - esm_gotemplate::time::Duration::MINUTE).format(RFC3339);
    check_query(
        false,
        Client { apply_interval_as_time_filter: true, ..vlogs.clone() },
        &[("query", VLOGS_QUERY), ("time", ts), ("start", minute_ago), ("end", ts)],
    );
    check_query(true, vlogs, &[("query", VLOGS_QUERY), ("start", ts), ("end", ts), ("step", "60s")]);
}
