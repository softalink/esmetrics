use super::*;
use crate::datasource::faker::FakeQuerierWithRegistry;
use crate::notifier::faker::init_fake_notifier;

const GROUP: &str = "TestRestore";

/// The name, the extra labels, the state and the restored time of an alert.
type Want<'a> = (&'a str, &'a [(&'a str, &'a str)], AlertState, Option<Time>);

fn rule(name: &str, for_: Duration, l: &[(&str, &str)]) -> config::Rule {
    config::Rule {
        alert: name.to_owned(),
        expr: name.to_owned(),
        for_: Some(for_),
        labels: strings(l),
        ..config::Rule::default()
    }
}

/// Runs the first evaluation of a group with the rules.
#[track_caller]
fn check(fqr: &FakeQuerierWithRegistry, rules: Vec<config::Rule>, want: &[Want], notifications: usize) {
    let (notifier, _restore) = init_fake_notifier();
    // Go leaves the IDs empty, as only the config parser sets them.
    let cfg = config::Group { name: GROUP.to_owned(), rules, ..config::Group::default() };
    let g = Group::new(&cfg, fqr, Duration::SECOND, &BTreeMap::new());
    g.init();
    std::thread::scope(|s| {
        s.spawn(|| g.start(&Context::new(), None, Some(Arc::new(fqr.clone()))));
        g.close();
    });

    let mut got = BTreeMap::new();
    for r in g.rules() {
        let Rule::Alerting(r) = r else { panic!("unexpected rule {r}") };
        got.append(&mut *r.alerts.write());
    }
    assert_eq!(got.len(), want.len());
    for (name, l, state, active_at) in want {
        let mut l = strings(l);
        l.insert(ALERT_NAME_LABEL.to_owned(), (*name).to_owned());
        l.insert(ALERT_GROUP_NAME_LABEL.to_owned(), GROUP.to_owned());
        let a = &got[&hash(&l)];
        assert_eq!((a.name.as_str(), a.state), (*name, *state));
        assert_eq!(a.restored, active_at.is_some());
        if let Some(active_at) = active_at {
            assert_eq!(a.active_at, *active_at);
        }
    }
    assert_eq!(notifier.counter(), notifications);
    fqr.reset();
}

/// A series with the state of an alert.
fn state_metric(name: &str, value: Time, l: &[(&str, &str)]) -> Metric {
    let own = [("__name__", ALERT_FOR_STATE_METRIC_NAME), (ALERT_NAME_LABEL, name), (ALERT_GROUP_NAME_LABEL, GROUP)];
    with_values(&[value.unix_secs() as f64], &[l, &own].concat())
}

/// A series with the value 0.
fn active(name: &str, l: &[(&str, &str)]) -> Metric {
    with_values(&[0.0], &[&[("__name__", name)], l].concat())
}

const FOO_STATE: &str = r#"ALERTS_FOR_STATE{alertgroup="TestRestore",alertname="foo"}"#;
const BAR_STATE: &str = r#"ALERTS_FOR_STATE{alertgroup="TestRestore",alertname="bar"}"#;
const FOO_DEV_STATE: &str = r#"ALERTS_FOR_STATE{alertgroup="TestRestore",alertname="foo",env="dev"}"#;
const DEV: &[(&str, &str)] = &[("env", "dev")];
const PROD: &[(&str, &str)] = &[("env", "prod")];

#[test]
fn group_restore() {
    use AlertState::{Firing, Pending};
    const SECOND: Duration = Duration::SECOND;
    let _lock = lock_globals();
    let fqr = FakeQuerierWithRegistry::default();
    let ts = Time::unix(Time::now().unix_secs() - 120, 0);

    // one active alert, no previous state
    fqr.set("foo", [active("foo", &[])]);
    check(&fqr, vec![rule("foo", SECOND, &[])], &[("foo", &[], Pending, None)], 0);

    // one active alert with state restore
    fqr.set("foo", [active("foo", &[])]);
    fqr.set(FOO_STATE, [state_metric("foo", ts, &[])]);
    check(&fqr, vec![rule("foo", SECOND, &[])], &[("foo", &[], Firing, Some(ts))], 1);

    // one rule, two active alerts, one with state restored
    fqr.set("foo", [active("foo", PROD), active("foo", DEV)]);
    // only env=prod has state metric, so only it will have state restore
    fqr.set(FOO_STATE, [state_metric("foo", ts, PROD)]);
    check(&fqr, vec![rule("foo", SECOND, &[])], &[("foo", DEV, Pending, None), ("foo", PROD, Firing, Some(ts))], 1);

    // two rules, two active alerts, one with state restored
    fqr.set("foo", [active("foo", &[])]);
    fqr.set("bar", [active("bar", &[])]);
    fqr.set(BAR_STATE, [state_metric("bar", ts, &[])]);
    check(
        &fqr,
        vec![rule("foo", SECOND, &[]), rule("bar", SECOND, &[])],
        &[("foo", &[], Pending, None), ("bar", &[], Firing, Some(ts))],
        1,
    );

    // two rules, two active alerts, two with state restored
    fqr.set("foo", [active("foo", &[])]);
    fqr.set("bar", [active("bar", &[])]);
    fqr.set(FOO_STATE, [state_metric("foo", ts, &[])]);
    fqr.set(BAR_STATE, [state_metric("bar", ts, &[])]);
    check(
        &fqr,
        vec![rule("foo", SECOND, &[]), rule("bar", Duration::HOUR, &[])],
        &[("foo", &[], Firing, Some(ts)), ("bar", &[], Pending, Some(ts))],
        1,
    );

    // one active alert but wrong state restore
    fqr.set("foo", [active("foo", &[])]);
    fqr.set(r#"ALERTS_FOR_STATE{alertname="bar",alertgroup="TestRestore"}"#, [state_metric("wrong alert", ts, &[])]);
    check(&fqr, vec![rule("foo", SECOND, &[])], &[("foo", &[], Pending, None)], 0);

    // one active alert with labels
    fqr.set("foo", [active("foo", &[])]);
    fqr.set(FOO_DEV_STATE, [state_metric("foo", ts, DEV)]);
    check(&fqr, vec![rule("foo", SECOND, DEV)], &[("foo", DEV, Firing, Some(ts))], 1);

    // one active alert with restore labels mismatch
    fqr.set("foo", [active("foo", &[])]);
    fqr.set(FOO_DEV_STATE, [state_metric("foo", ts, &[("env", "dev"), ("team", "foo")])]);
    check(&fqr, vec![rule("foo", SECOND, DEV)], &[("foo", DEV, Pending, None)], 0);

    // two active alerts with dynamic labels and restore
    let ts2 = ts + SECOND;
    fqr.set(FOO_STATE, [state_metric("foo", ts, DEV), state_metric("foo", ts2, PROD)]);
    fqr.set("foo", [active("foo", DEV), active("foo", PROD)]);
    check(
        &fqr,
        vec![rule("foo", SECOND, &[("env", "{{$labels.env}}")])],
        &[("foo", DEV, Firing, Some(ts)), ("foo", PROD, Firing, Some(ts2))],
        2,
    );
}
