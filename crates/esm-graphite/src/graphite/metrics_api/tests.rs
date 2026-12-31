use std::sync::Arc;

use esm_http::httpserver::{Request, ResponseWriter};
use esm_promql::searchutil::Deadline;

use crate::graphite::storage::GraphiteStorage;
use crate::graphite::test_storage::TestStorage;
use crate::testdata::{rows, str, strings};

use super::{
    add_automatic_variants as variants, filter_leaves as leaves, get_regexp_for_query as regexp_for, sort_paths as sort,
};

#[test]
fn get_regexp_for_query() {
    for row in rows("TestGetRegexpForQuery", "f", 19) {
        let (query, delimiter) = (str(&row[0]), str(&row[1]).as_bytes()[0]);
        let re = regexp_for(query, delimiter).unwrap_or_else(|e| panic!("{query}: {e:#}"));
        assert_eq!(re.as_str(), str(&row[2]), "unexpected regexp for query={query}");
    }
}

#[test]
fn sort_paths() {
    for row in rows("TestSortPaths", "f", 3) {
        let mut paths = strings(&row[0]);
        sort(&mut paths, str(&row[1]));
        assert_eq!(paths, strings(&row[2]));
    }
}

#[test]
fn filter_leaves() {
    for row in rows("TestFilterLeaves", "f", 5) {
        assert_eq!(leaves(strings(&row[0]), str(&row[1])), strings(&row[2]));
    }
}

#[test]
fn add_automatic_variants() {
    for row in rows("TestAddAutomaticVariants", "f", 7) {
        assert_eq!(variants(str(&row[0]), str(&row[1])), str(&row[2]));
    }
}

type Handler = fn(&Arc<dyn GraphiteStorage>, &Deadline, i64, &mut ResponseWriter, &mut Request) -> anyhow::Result<()>;

fn call(handler: Handler, storage: &Arc<TestStorage>, target: &str) -> (String, String) {
    let storage: Arc<dyn GraphiteStorage> = storage.clone();
    let mut r = Request::new("GET", target).unwrap();
    let mut w = ResponseWriter::recorder();
    handler(&storage, &Deadline::default(), 1_000_000_000_000, &mut w, &mut r)
        .unwrap_or_else(|e| panic!("{target}: {e:#}"));
    let content_type = w.headers().value("Content-Type").to_owned();
    (String::from_utf8(w.body().to_vec()).unwrap(), content_type)
}

fn storage() -> Arc<TestStorage> {
    TestStorage::with_series(&[("a.b.c", &[]), ("a.d", &[]), ("a.d.e", &[])])
}

#[test]
fn find_expand_and_index() {
    let s = storage();
    let find = |query: &str| call(super::metrics_find_handler, &s, &format!("/metrics/find?{query}")).0;
    assert_eq!(
        find("query=a.*&wildcards=1"),
        concat!(
            r#"[{"id":"a.b.","text":"b","allowChildren":1,"expandable":1,"leaf":0},"#,
            r#"{"id":"a.d","text":"d","allowChildren":1,"expandable":1,"leaf":0},"#,
            r#"{"id":"a.*","text": "*","allowChildren":1,"expandable":1,"leaf":0}]"#
        )
    );
    assert_eq!(
        find("query=a.b&format=completer&wildcards=1"),
        r#"{"metrics":[{"path":"a.b.","name":"b","is_leaf":0}]}"#
    );
    let expand = |query: &str| call(super::metrics_expand_handler, &s, &format!("/metrics/expand?{query}")).0;
    assert_eq!(expand("query=a.*&query=a.b.*"), r#"["a.b.","a.d.","a.b.c","a.d"]"#);
    assert_eq!(expand("query=a.{b,d}.*&groupByExpr=1&jsonp=f"), r#"f({"results":{"a.{b,d}.*":["a.b.c","a.d.e"]}})"#);
    let (body, content_type) = call(super::metrics_index_handler, &s, "/metrics/index.json?jsonp=cb");
    assert_eq!(body, r#"cb(["a.b.c","a.d","a.d.e"])"#);
    assert_eq!(content_type, "text/javascript; charset=utf-8");
}

/// The expected bodies are the output of Go's templates for the same input.
#[test]
fn responses_are_the_bytes_of_go_templates() {
    let paths: Vec<String> = ["a.b", "a.b.", "a.c<'>", "a.d."].map(String::from).to_vec();
    assert_eq!(
        super::find_response_tree_json(&paths, ".", true),
        r#"[{"id":"a.b","text":"b","allowChildren":1,"expandable":1,"leaf":0},{"id":"a.c\u003c\u0027>","text":"c\u003c\u0027>","allowChildren":0,"expandable":0,"leaf":1},{"id":"a.d.","text":"d","allowChildren":1,"expandable":1,"leaf":0},{"id":"a.*","text": "*","allowChildren":1,"expandable":1,"leaf":0}]"#
    );
    assert_eq!(
        super::find_response_completer(&paths, ".", true),
        r#"{"metrics":[{"path":"a.b","name":"b","is_leaf":1},{"path":"a.b.","name":"b","is_leaf":0},{"path":"a.c\u003c\u0027>","name":"c\u003c\u0027>","is_leaf":1},{"path":"a.d.","name":"d","is_leaf":0},{"name": "*"}]}"#
    );
}

#[test]
fn tag_responses() {
    let s = storage();
    let storage: Arc<dyn GraphiteStorage> = s.clone();
    let run = |handler: Handler, method: &str, target: &str| {
        let mut r = Request::new(method, target).unwrap();
        let mut w = ResponseWriter::recorder();
        handler(&storage, &Deadline::default(), 1_000_000_000_000, &mut w, &mut r).unwrap();
        String::from_utf8(w.body().to_vec()).unwrap()
    };
    use crate::graphite as g;
    assert_eq!(run(g::tags_handler, "GET", "/tags?limit=1"), r#"[{"tag":"name"}]"#);
    assert_eq!(
        run(g::tags_auto_complete_tags_handler, "GET", "/tags/autoComplete/tags?tagPrefix=a.b"),
        r#"["name","\"q\""]"#
    );
    assert_eq!(run(g::tags_auto_complete_values_handler, "GET", "/t?tag=x&expr=name%3Da"), "[]");
    assert_eq!(run(g::tags_find_series_handler, "GET", "/t?expr=name!%3D~a&limit=2"), r#"["a.b.c","a.d"]"#);
    assert_eq!(run(g::tags_tag_series_handler, "GET", "/t?path=m%3Bz%3D1%3Ba%3D2"), r#""m;a=2;z=1""#);
    assert_eq!(run(g::tags_tag_multi_series_handler, "GET", "/t?path=m&path=n"), r#"["m","n"]"#);
    assert_eq!(run(g::tags_del_series_handler, "GET", "/t?path=m%3Ba%3D2&extra_label=e%3D1"), "true");
    let mut r = Request::new("GET", "/tags/x?limit=1").unwrap();
    let mut w = ResponseWriter::recorder();
    g::tag_values_handler(&storage, &Deadline::default(), 0, "x", &mut w, &mut r).unwrap();
    assert_eq!(w.body(), br#"{"tag":"x","values":[{"count":1,"value":"a"}]}"#);
    let calls = s.calls();
    for call in [
        "graphite_tags a\\.b 100000",
        "search_metric_names __name__=\"a\"",
        "search_metric_names __name__!~\"^(?:a).*\"",
        "register [(\"__name__\", \"m\"), (\"a\", \"2\"), (\"z\", \"1\")]",
        "delete_series __name__=\"m\",a=\"2\",e=\"1\"",
    ] {
        assert!(calls.iter().any(|c| c == call), "missing {call}: {calls:?}");
    }
}

/// The status, the body and the nosniff header of a request with a `jsonp` arg.
fn jsonp_response(path: &str, jsonp: &str) -> Result<(String, String), u16> {
    use crate::graphite::{
        function_details_handler, functions_handler, render_handler, tags_auto_complete_tags_handler,
        tags_auto_complete_values_handler,
    };
    let s = storage();
    let storage: Arc<dyn GraphiteStorage> = s.clone();
    let separator = if path.contains('?') { '&' } else { '?' };
    let target = format!("{path}{separator}jsonp={}", esm_http::url::query_escape(jsonp));
    let mut r = Request::new("GET", &target).unwrap();
    let mut w = ResponseWriter::recorder();
    let (d, now) = (Deadline::default(), 1_000_000_000_000);
    let route = path.split('?').next().unwrap();
    let res = match route {
        "/metrics/find" => super::metrics_find_handler(&storage, &d, now, &mut w, &mut r),
        "/metrics/expand" => super::metrics_expand_handler(&storage, &d, now, &mut w, &mut r),
        "/metrics/index.json" => super::metrics_index_handler(&storage, &d, now, &mut w, &mut r),
        "/render" => render_handler(&storage, &d, now, &mut w, &mut r),
        "/tags/autoComplete/values" => tags_auto_complete_values_handler(&storage, &d, now, &mut w, &mut r),
        "/tags/autoComplete/tags" => tags_auto_complete_tags_handler(&storage, &d, now, &mut w, &mut r),
        "/functions" => functions_handler(&mut w, &mut r),
        _ => function_details_handler("absolute", &mut w, &mut r),
    };
    match res {
        Ok(()) => {
            Ok((String::from_utf8(w.body().to_vec()).unwrap(), w.headers().value("X-Content-Type-Options").to_owned()))
        }
        Err(e) => {
            assert!(s.calls().is_empty(), "{route} queried the storage before rejecting {jsonp:?}");
            assert!(w.body().is_empty());
            let e = e.downcast_ref::<esm_http::httpserver::ErrorWithStatusCode>().map_or(0, |e| e.status_code);
            Err(e)
        }
    }
}

#[test]
fn jsonp_callbacks_are_identifiers() {
    const ROUTES: [&str; 8] = [
        "/metrics/find?query=a.*",
        "/metrics/expand?query=a.*",
        "/metrics/index.json",
        "/render?format=json&target=*&from=120&until=140",
        "/tags/autoComplete/values?tag=name",
        "/tags/autoComplete/tags",
        "/functions",
        "/functions/absolute",
    ];
    let long = "a".repeat(129);
    let bad = ["alert(1)//", "a b", "1a", "a.", ".a", "a..b", "a;b", "a<b", "é", long.as_str()];
    for route in ROUTES {
        for jsonp in ["cb", "$._a1.b$", &long[1..]] {
            let (body, nosniff) = jsonp_response(route, jsonp).unwrap_or_else(|e| panic!("{route} {jsonp}: {e}"));
            assert!(body.starts_with(&format!("{jsonp}(")) && body.ends_with(')'), "{route}: {body}");
            assert_eq!(nosniff, "nosniff", "{route}");
        }
        for jsonp in bad {
            assert_eq!(jsonp_response(route, jsonp).err(), Some(400), "{route} {jsonp:?}");
        }
    }
}
