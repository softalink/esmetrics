//! The `synctest` tests of Go. They replace the clock of the process, so they have their own binary.
mod rule {
    use std::collections::BTreeMap;

    use esm_alert::config;
    use esm_alert::datasource::faker::FakeQuerier;
    use esm_alert::datasource::{Label, Metric};
    use esm_alert::notifier::Alert;
    use esm_alert::rule::{Group, Rule};
    use esm_gotemplate::time::{Duration, Time};
    use esm_runtime::clock::FakeClock;
    use esm_util::contextutil::Context;

    /// Ensures that the fix for <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/9543> is preserved
    /// while allowing query templates in labels (<https://github.com/VictoriaMetrics/VictoriaMetrics/issues/9783>).
    #[test]
    fn alerting_rule_active_at_preserved_in_annotations() {
        let clock = FakeClock::install(946_684_800_000_000_000);
        let strings = |k: &str, v: &str| BTreeMap::from([(k.to_owned(), v.to_owned())]);
        let mut rule = config::Rule::default();
        rule.alert = "TestActiveAtPreservation".to_owned();
        rule.labels = strings("test_query_in_label", r#"{{ "static_value" }}"#);
        rule.annotations = strings("description", "Alert active since {{ $activeAt }}");
        // Add a metric that should trigger the alert
        let fq = FakeQuerier::default();
        fq.add([Metric { labels: vec![Label::new("instance", "server1")], timestamps: vec![1], values: vec![1.0] }]);
        let mut cfg = config::Group::default();
        cfg.rules = vec![rule];
        let group = Group::new(&cfg, &fq, Duration::ZERO, &BTreeMap::new());
        let exec = |ts: Time| -> Alert {
            let rule = group.rules().remove(0);
            rule.exec(&Context::new(), ts, 0, None).unwrap();
            let Rule::Alerting(rule) = rule else { panic!("unexpected type of {rule}") };
            let mut alerts = rule.get_alerts();
            assert_eq!(alerts.len(), 1);
            alerts.remove(0)
        };
        let shown = |ts: Time| ts.format("2006-01-02 15:04:05");

        // First execution - creates new alert
        let ts1 = Time::now();
        let first = exec(ts1);
        // Verify first execution: activeAt should be ts1 and annotation should reflect it
        assert_eq!(first.active_at, ts1);
        assert!(first.annotations["description"].contains(&shown(ts1)));

        // Second execution - should preserve activeAt in annotation
        clock.advance(std::time::Duration::from_secs(2));
        let ts2 = Time::now();
        assert_ne!(shown(ts2), shown(ts1));
        let second = exec(ts2);
        // Critical test: activeAt should still be ts1, not ts2
        assert_eq!(second.active_at, ts1);
        // Critical test: annotation should still contain ts1 time, not ts2
        assert!(second.annotations["description"].contains(&shown(ts1)));
        // Additional verification: annotation should NOT contain ts2 time
        assert!(!second.annotations["description"].contains(&shown(ts2)));
        // Verify query template in labels still works (this would fail if query templates were broken)
        assert_eq!(first.labels["test_query_in_label"], "static_value");
    }
}
