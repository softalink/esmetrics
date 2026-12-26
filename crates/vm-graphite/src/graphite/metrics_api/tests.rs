use std::sync::Arc;

use vm_http::httpserver::{Request, ResponseWriter};
use vm_promql::searchutil::Deadline;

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
            r#"{"id":"a.*","text":"*","allowChildren":1,"expandable":1,"leaf":0}]"#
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
