use std::io::Read;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

use esm_gotemplate::time::{RFC3339, Time, parse_rfc3339};
use esm_http::httpserver::{Request, ResponseWriter};
use esm_http::promauth::{BasicAuthConfig, HttpClientConfig, Secret};
use esm_protocol::promrelabel::{ParsedConfigs, parse_relabel_configs_data};
use serde_json::Value;

use super::super::alertmanager::ALERT_MANAGER_PATH;
use super::*;
use crate::testutil::TestServer;

const HEADER: &str = "TenantID";

#[test]
fn alert_manager_addr() {
    let addr = "http://localhost";
    let generator: AlertUrlGenerator = Arc::new(|_| String::new());
    let am = AlertManager::new(addr, generator, &HttpClientConfig::default(), None, Duration::ZERO).unwrap();
    assert_eq!(am.addr(), addr);
}

fn check_alert(a: &Value) {
    assert_eq!(a["generatorURL"], "0/0");
    for field in ["startsAt", "endsAt"] {
        assert!(!parse_rfc3339(RFC3339, a[field].as_str().unwrap()).unwrap().is_zero());
    }
    assert_eq!(a["labels"].as_object().unwrap().len(), 1);
    assert_eq!(a["annotations"].as_object().unwrap().len(), 2);
}

fn answer(w: &mut ResponseWriter, r: &mut Request, c: i32) {
    assert_eq!(r.path(), ALERT_MANAGER_PATH);
    assert_eq!(r.basic_auth(), Some(("foo".to_owned(), "bar".to_owned())));
    assert_eq!(r.method, "POST");
    let header = r.header(HEADER).to_owned();
    let mut body = Vec::new();
    r.body.read_to_end(&mut body).unwrap();
    match c {
        0 => return w.abort(),
        1 => {
            assert_eq!(header, "foo");
            return w.write_header(500);
        }
        _ => {}
    }
    let alerts: Vec<Value> = serde_json::from_slice(&body).unwrap();
    assert_eq!(alerts.len(), 1);
    let labels = &alerts[0]["labels"];
    match c {
        2 => {
            check_alert(&alerts[0]);
            assert_eq!(header, "bar");
        }
        3 => {
            assert_eq!(labels.as_object().unwrap().len(), 3);
            assert_eq!(labels["env"], "prod");
            assert_eq!(header, "bar");
        }
        5 => assert_eq!(labels["env"], "production"),
        6 => assert_eq!(labels["env"], "dev"),
        _ => {}
    }
}

fn configs(data: &str) -> Arc<ParsedConfigs> {
    Arc::new(parse_relabel_configs_data(data.as_bytes()).unwrap())
}

#[test]
fn alert_manager_send() {
    let c = Arc::new(AtomicI32::new(-1));
    let calls = Arc::clone(&c);
    let srv = TestServer::new(move |w, r| answer(w, r, calls.fetch_add(1, Ordering::SeqCst) + 1));
    let auth = HttpClientConfig {
        basic_auth: Some(BasicAuthConfig {
            username: "foo".to_owned(),
            password: Some(Secret("bar".to_owned())),
            ..BasicAuthConfig::default()
        }),
        headers: vec![format!("{HEADER}:foo")],
        ..HttpClientConfig::default()
    };
    let new_alert_manager = |configs| {
        let generator: AlertUrlGenerator = Arc::new(|a: &Alert| format!("{}/{}", a.group_id, a.id));
        let url = format!("{}{ALERT_MANAGER_PATH}", srv.url);
        AlertManager::new(&url, generator, &auth, Some(configs), Duration::ZERO).unwrap()
    };
    let alert = |name: &str, l: &[(&str, &str)]| Alert { name: name.into(), labels: strings(l), ..Alert::default() };
    let ctx = Context::new();
    let headers = strings(&[(HEADER, "bar")]);
    let am = new_alert_manager(configs(
        r#"
- action: drop
  if: '{tenant="0"}'
  regex: ".*"
- target_label: "env"
  replacement: "prod"
  if: '{tenant="1"}'
"#,
    ));

    let simple = [("a", "b")];
    // connection error
    assert!(am.send(&ctx, &[alert("", &simple)], &[labels(&simple)], &Headers::new()).is_err());
    // wrong http code
    assert!(am.send(&ctx, &[alert("", &simple)], &[labels(&simple)], &Headers::new()).is_err());
    assert!(am.last_error().contains("invalid SC 500"));

    let named = [("alertname", "alert0")];
    let full = Alert {
        start: Time::now(),
        end: Time::now(),
        annotations: strings(&[("a", "b"), ("c", "d")]),
        ..alert("alert0", &named)
    };
    am.send(&ctx, &[full], &[labels(&named)], &headers).unwrap();
    assert_eq!(am.last_error(), "");

    // drop tenant0 alert message during relabeling
    let (l0, l1) = ([("rule", "test"), ("tenant", "0")], [("rule", "test"), ("tenant", "1")]);
    am.send(&ctx, &[alert("alert1", &l0), alert("alert2", &l1)], &[labels(&l0), labels(&l1)], &headers).unwrap();

    let rule = [("rule", "test")];
    am.send(
        &ctx,
        &[alert("alert1", &rule), alert("alert2", &[])],
        &[labels(&rule), labels(&[("", "")])],
        &Headers::new(),
    )
    .unwrap();
    assert_eq!(c.load(Ordering::SeqCst), 4);

    // test shared alert labels modification
    // relabel configs must set different values
    // and do not modify shared
    let env = |value: &str| {
        let rule = "- target_label: env\n  replacement: VALUE\n  if: '{env=\"unset\"}'\n";
        new_alert_manager(configs(&rule.replace("VALUE", value)))
    };
    let (am1, am2) = (env("production"), env("dev"));
    let alerts = [alert("alert2", &l1)];
    let shared = [labels(&[("rule", "test"), ("tenant", "1"), ("env", "unset")])];
    am1.send(&ctx, &alerts, &shared, &headers).unwrap();
    assert_eq!(c.load(Ordering::SeqCst), 5);
    am2.send(&ctx, &alerts, &shared, &headers).unwrap();
    assert_eq!(c.load(Ordering::SeqCst), 6);
    [am, am1, am2].iter().for_each(Notifier::close);
}
