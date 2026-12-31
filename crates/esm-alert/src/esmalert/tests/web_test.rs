use esm_gotemplate::time::Time;
use esm_http::client::Client as Http;
use esm_http::url::query_escape;
use serde_json::Value;

use super::super::filters::{RulesFilter, parse_matches};
use super::super::web::RequestHandler;
use super::*;
use crate::rule::{AlertingRule, ApiRule, PARAM_ALERT_ID, PARAM_GROUP_ID, PARAM_RULE_ID, new_alert_api};
use crate::testutil::TestServer;

fn serve(m: Manager) -> TestServer {
    let rh = RequestHandler::new(Arc::new(m));
    TestServer::new(move |w, r| {
        rh.handle(w, r);
    })
}

/// The response, whose status has to be `status`. Values in the query of `path` are escaped here.
#[track_caller]
fn get(ts: &TestServer, path: &str, status: u16) -> String {
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let escape = |pair: &str| {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        format!("{}={}", query_escape(name), query_escape(value))
    };
    let query: Vec<String> = query.split('&').filter(|p| !p.is_empty()).map(escape).collect();
    let resp = Http::default().get(&format!("{}{path}?{}", ts.url, query.join("&"))).unwrap();
    assert_eq!(resp.status, status, "{path} {query:?}");
    String::from_utf8(resp.bytes().unwrap()).unwrap()
}

#[track_caller]
fn get_json(ts: &TestServer, path: &str) -> Value {
    serde_json::from_str(&get(ts, path, 200)).unwrap()
}

#[track_caller]
fn len(v: &Value) -> usize {
    v.as_array().unwrap().len()
}

/// The server, its groups, and the rules of the last one.
struct Fixture {
    ts: TestServer,
    groups: Vec<Arc<Group>>,
    ar: Arc<AlertingRule>,
    rules: Vec<ApiRule>,
}

fn fixture() -> Fixture {
    let fq = FakeQuerier::default();
    fq.add([Metric { labels: Vec::new(), values: vec![1.0], timestamps: vec![0] }]);
    let m = new_manager(None);
    let mut groups = Vec::new();
    for kind in ["prometheus", "", "graphite"] {
        let cfg = GroupConfig {
            file: "rules.yaml".to_owned(),
            kind: config::Type::raw(kind),
            concurrency: 1,
            ..group(
                "group",
                vec![
                    RuleConfig { labels: strings(&[("job", "foo")]), ..alert("alert", "") },
                    RuleConfig { id: 1, labels: strings(&[("job", "bar")]), ..record("record", "") },
                ],
            )
        };
        let g = Group::new(&cfg, &fq, Duration::MINUTE, &BTreeMap::new());
        g.exec_once(&Context::new(), None, Time::default());
        m.add_group(Arc::clone(&g));
        groups.push(g);
    }
    let rules = groups[2].rules();
    let Rule::Alerting(ar) = &rules[0] else { panic!("unexpected rule {}", rules[0]) };
    Fixture { ar: Arc::clone(ar), rules: rules.iter().map(Rule::to_api).collect(), ts: serve(m), groups }
}

#[test]
fn handler() {
    let _lock = lock_globals();
    let (_notifier, _restore) = init_fake_notifier();
    let f = fixture();
    check_pages(&f);
    check_alerts(&f);
    check_rules(&f);
    check_rule_filters(&f.ts);
    check_exclude_alerts(&f.ts);
}

fn check_pages(f: &Fixture) {
    for path in ["", "/vmalert", "/vmalert/alerts", "/vmalert/groups", "/vmalert/notifiers", "/rules"] {
        assert!(get(&f.ts, path, 200).trim_end().ends_with("</html>"), "{path}");
    }
    for r in &f.rules {
        get(&f.ts, &format!("/vmalert/{}", r.web_link()), 200);
    }
    for a in &f.rules[0].alerts {
        get(&f.ts, &format!("/vmalert/{}", a.web_link()), 200);
    }
    get(&f.ts, &format!("/vmalert/rule?{PARAM_GROUP_ID}=0&{PARAM_RULE_ID}=1"), 404);
    get(&f.ts, &format!("/vmalert/rule?{PARAM_GROUP_ID}=1&{PARAM_RULE_ID}=0"), 404);
    // Go has no test for the static files.
    assert!(get(&f.ts, "/vmalert/static/css/custom.css", 200).contains("body"));
    get(&f.ts, "/vmalert/static/absent", 404);
}

fn check_alerts(f: &Fixture) {
    let count = |path: &str| len(&get_json(&f.ts, path)["data"]["alerts"]);
    assert_eq!(count("/api/v1/alerts"), 3);
    assert_eq!(count("/vmalert/api/v1/alerts"), 3);
    get(&f.ts, "/api/v1/alerts?datasource_type=test", 400);
    assert_eq!(count("/api/v1/alerts?datasource_type=prometheus"), 2);
    assert_eq!(count(r#"/api/v1/alerts?match[]={job="foo"}"#), 3);
    assert_eq!(count(r#"/api/v1/alerts?match[]={job="bar"}"#), 0);

    // /api/v1/alert?alertID&groupID
    let want = new_alert_api(&f.ar, &f.ar.get_alerts()[0]);
    for prefix in ["/", "/vmalert/"] {
        assert_eq!(get(&f.ts, &format!("{prefix}{}", want.api_link()), 200), want.to_json());
    }

    // /api/v1/alert?badParams
    for prefix in ["", "/vmalert"] {
        let path = format!("{prefix}/api/v1/alert");
        get(&f.ts, &format!("{path}?{PARAM_GROUP_ID}=0&{PARAM_ALERT_ID}=1"), 404);
        get(&f.ts, &format!("{path}?{PARAM_GROUP_ID}=1&{PARAM_ALERT_ID}=0"), 404);
        // bad request, alertID is missing
        get(&f.ts, &format!("{path}?{PARAM_GROUP_ID}=1"), 400);
    }
}

fn check_rules(f: &Fixture) {
    let rule = &f.rules[0];
    let group = f.groups[0].to_api();
    for prefix in ["/", "/vmalert/"] {
        assert_eq!(len(&get_json(&f.ts, &format!("{prefix}api/v1/rules"))["data"]["groups"]), 3);

        // /api/v1/rule?ruleID&groupID
        let got = get_json(&f.ts, &format!("{prefix}{}", rule.api_link()));
        assert_eq!(got["id"], rule.id.as_str());
        assert!(len(&got["updates"]) > 0);

        // /api/v1/group?groupID
        assert_eq!(get_json(&f.ts, &format!("{prefix}{}", group.api_link()))["id"], group.id.as_str());
    }
}

fn check_rule_filters(ts: &TestServer) {
    let check = |path: &str, status: u16, groups: usize, rules: usize| {
        let body = get(ts, path, status);
        if status != 200 {
            return;
        }
        let list: Value = serde_json::from_str(&body).unwrap();
        let list = list["data"]["groups"].as_array().unwrap();
        assert_eq!(list.len(), groups, "{path}");
        assert_eq!(list.iter().map(|g| len(&g["rules"])).sum::<usize>(), rules, "{path}");
    };

    check("/api/v1/rules?type=alert", 200, 3, 3);
    check("/api/v1/rules?type=record", 200, 3, 3);
    check("/api/v1/rules?type=records", 400, 0, 0);

    check("/vmalert/api/v1/rules?type=alert", 200, 3, 3);
    check("/vmalert/api/v1/rules?type=record", 200, 3, 3);
    check("/vmalert/api/v1/rules?type=recording", 400, 0, 0);

    check("/vmalert/api/v1/rules?datasource_type=prometheus", 200, 2, 4);
    check("/vmalert/api/v1/rules?datasource_type=graphite", 200, 1, 2);
    check("/vmalert/api/v1/rules?datasource_type=graphiti", 400, 0, 0);

    // invalid match[] params
    check(r#"/vmalert/api/v1/rules?match[]={job=!"foo"}"#, 400, 0, 0);
    check(r#"/vmalert/api/v1/rules?match[]={job="foo"}"#, 200, 3, 3);
    check(r#"/vmalert/api/v1/rules?match[]={job="bar"}"#, 200, 3, 3);
    check(r#"/vmalert/api/v1/rules?match[]={job="bar"}&match[]={job="foo"}"#, 200, 3, 6);
    check(r#"/vmalert/api/v1/rules?match[]={job="barzz"}"#, 200, 0, 0);

    // no filtering expected due to bad params
    check("/api/v1/rules?type=badParam", 400, 0, 0);
    check("/api/v1/rules?foo=bar", 200, 3, 6);

    check("/api/v1/rules?rule_group[]=foo&rule_group[]=bar", 200, 0, 0);
    check("/api/v1/rules?rule_group[]=foo&rule_group[]=group&rule_group[]=bar", 200, 3, 6);

    check("/api/v1/rules?rule_group[]=group&file[]=foo", 200, 0, 0);
    check("/api/v1/rules?rule_group[]=group&file[]=rules.yaml", 200, 3, 6);

    check("/api/v1/rules?rule_group[]=group&file[]=rules.yaml&rule_name[]=foo", 200, 0, 0);
    check("/api/v1/rules?rule_group[]=group&file[]=rules.yaml&rule_name[]=alert", 200, 3, 3);
    check("/api/v1/rules?rule_group[]=group&file[]=rules.yaml&rule_name[]=alert&rule_name[]=record", 200, 3, 6);

    check("/api/v1/rules?group_limit=1", 200, 1, 2);
    check("/api/v1/rules?group_limit=1&type=alert", 200, 1, 1);
    check("/api/v1/rules?group_limit=1&type=record", 200, 1, 1);
    check("/api/v1/rules?group_limit=2", 200, 2, 4);
    check("/api/v1/rules?group_limit=1&page_num=1", 200, 1, 2);
}

fn check_exclude_alerts(ts: &TestServer) {
    let count = |path: &str| {
        let list = get_json(ts, path);
        let groups = list["data"]["groups"].as_array().unwrap().clone();
        let rules = groups.iter().flat_map(|g| g["rules"].as_array().unwrap());
        rules.map(|r| r["alerts"].as_array().map_or(0, Vec::len)).sum::<usize>()
    };
    // check if response returns active alerts by default
    assert!(count("/api/v1/rules?rule_group[]=group&file[]=rules.yaml") > 0);
    // disable returning alerts via param
    assert_eq!(count("/api/v1/rules?rule_group[]=group&file[]=rules.yaml&exclude_alerts=true"), 0);
}

#[test]
fn empty_response() {
    let _lock = lock_globals();
    let ts = serve(new_manager(None));
    for prefix in ["", "/vmalert"] {
        // no groups /api/v1/alerts
        assert_eq!(len(&get_json(&ts, &format!("{prefix}/api/v1/alerts"))["data"]["alerts"]), 0);
        // no groups /api/v1/rules
        assert_eq!(len(&get_json(&ts, &format!("{prefix}/api/v1/rules"))["data"]["groups"]), 0);
    }

    let m = new_manager(None);
    m.add_group(Group::new(&group("test", vec![]), &FakeQuerier::default(), Duration::MINUTE, &BTreeMap::new()));
    let ts = serve(m);
    for prefix in ["", "/vmalert"] {
        // empty group /api/v1/rules
        let list = get_json(&ts, &format!("{prefix}/api/v1/rules"));
        assert_eq!(len(&list["data"]["groups"]), 1);
        assert_eq!(len(&list["data"]["groups"][0]["rules"]), 0);
    }
}

#[test]
fn matches_rule() {
    let f = |selectors: &[&str], l: &[(&str, &str)], want: bool| {
        let selectors: Vec<String> = selectors.iter().map(|s| (*s).to_owned()).collect();
        let rf = RulesFilter { matches: parse_matches(&selectors).unwrap(), ..RulesFilter::default() };
        let r = ApiRule { labels: strings(l), ..ApiRule::default() };
        assert_eq!(rf.matches_rule(&r), want, "{selectors:?} {l:?}");
    };

    f(&[], &[("foo", "bar")], true);

    f(&[r#"{foo="bar"}"#], &[("foo", "bar")], true);
    f(&[r#"{foo="bar"}"#], &[("foo", "baz")], false);

    f(&[r#"{foo="bar"}"#], &[("bar", "baz")], false);
    f(&[r#"{foo=""}"#], &[("bar", "baz")], true);

    f(&[r#"{foo!="bar"}"#], &[("foo", "baz")], true);
    f(&[r#"{foo!="bar"}"#], &[("foo", "bar")], false);

    f(&[r#"{foo=~"bar.*"}"#], &[("foo", "bar")], true);
    f(&[r#"{foo=~"bar.*"}"#], &[("foo", "baz")], false);
    f(&[r#"{bar=~"baz|bar"}"#], &[("bar", "baz")], true);
    f(&[r#"{bar=~"baz|bar"}"#], &[("bar", "bar")], true);
    f(&[r#"{bar=~"baz|bar"}"#], &[("bar", "foo")], false);

    f(&[r#"{foo!~"bar.*"}"#], &[("foo", "baz")], true);
    f(&[r#"{foo!~"bar.*"}"#], &[("foo", "bar")], false);

    // single match[] with multiple filters
    f(&[r#"{job="foo",instance="bar"}"#], &[("job", "foo"), ("instance", "bar")], true);
    f(&[r#"{job="foo",instance="bar"}"#], &[("job", "other"), ("instance", "bar")], false);

    f(&[r#"{foo="bar",baz=~"b.*"}"#], &[("foo", "bar"), ("baz", "bazinga")], true);
    f(&[r#"{foo="bar",baz=~"b.*"}"#], &[("foo", "other"), ("baz", "bazinga")], false);

    // multiple matches[]
    f(&[r#"{foo="bar"}"#, r#"{foo="baz"}"#], &[("foo", "baz")], true);
    f(&[r#"{foo="bar"}"#, r#"{foo="baz"}"#], &[("foo", "unknown")], false);
    f(&[r#"{foo=~"bar.*"}"#, r#"{bar=~"baz.*"}"#], &[("bar", "bazinga")], true);
    f(&[r#"{foo=~"bar.*"}"#, r#"{bar=~"baz.*"}"#], &[("foo", "bartender")], true);
    f(&[r#"{foo=~"bar.*"}"#, r#"{bar=~"baz.*"}"#], &[("foo", "other"), ("bar", "other")], false);
    f(&[r#"{job="foo",instance="bar"}"#, r#"{foo="bar"}"#], &[("foo", "bar")], true);
    f(&[r#"{job="foo", instance="bar"}"#, r#"{foo="bar"}"#], &[("instance", "barr"), ("job", "foo")], false);
}

/// Go has no such test. The expected links are those of the official binary.
#[test]
fn page_links() {
    let _lock = lock_globals();
    let ts = serve(new_manager(None));
    for (path, links) in [
        ("/", ["vmalert/static/css/custom.css", "vmalert", "vmalert/groups"]),
        ("/vmalert/alerts", ["static/css/custom.css", "../vmalert", "groups"]),
    ] {
        let page = get(&ts, path, 200);
        for link in links {
            assert!(page.contains(&format!("href=\"{link}\"")), "{path}: {link}");
        }
    }
}

/// The result of Go.
#[test]
fn paging_without_groups_has_a_page() {
    let handler = RequestHandler::new(Arc::new(new_manager(None)));
    let f = |page_num| handler.groups(&RulesFilter { max_groups: 5, page_num, ..RulesFilter::default() }).to_json();
    assert_eq!(f(0), r#"{"status":"success","total_pages":1,"data":{"groups":[]}}"#);
    assert_eq!(f(1), r#"{"status":"success","data":{"groups":[]}}"#);
}
