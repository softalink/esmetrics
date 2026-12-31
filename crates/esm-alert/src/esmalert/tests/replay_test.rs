use anyhow::{Result, anyhow};
use esm_gotemplate::time::Time;
use esm_http::client::Request;
use esm_http::httpserver::with_status_code;

use super::super::flags::*;
use super::*;
use crate::datasource::{Querier, QuerierParams, QueryResult};
use crate::remotewrite::TimeSeries;

/// The timestamps, which are the values too, by time range and expression.
type Registry = &'static [(&'static str, &'static [(&'static str, &'static [i64])])];

#[derive(Clone)]
struct FakeReplayQuerier(Registry);

impl Querier for FakeReplayQuerier {
    fn query(&self, _ctx: &Context, _query: &str, _ts: Time) -> Result<(QueryResult, Request)> {
        Err(anyhow!("unexpected instant query"))
    }

    fn query_range(&self, _ctx: &Context, query: &str, from: Time, to: Time) -> Result<QueryResult> {
        metricsql::parse(query).map_err(|e| with_status_code(e, 422))?;
        let key = format!("{}+{}", from.format("15:04:05"), to.format("15:04:05"));
        let (_, ranges) =
            self.0.iter().find(|(q, _)| *q == query).ok_or_else(|| anyhow!("unexpected query received: {query:?}"))?;
        let (_, timestamps) = ranges
            .iter()
            .find(|(range, _)| *range == key)
            .ok_or_else(|| anyhow!("unexpected time range received: {key:?}"))?;
        let values = timestamps.iter().map(|ts| *ts as f64).collect();
        let metric = Metric { labels: Vec::new(), timestamps: timestamps.to_vec(), values };
        let data = if timestamps.is_empty() { Vec::new() } else { vec![metric] };
        Ok(QueryResult { data, ..QueryResult::default() })
    }
}

impl QuerierBuilder for FakeReplayQuerier {
    fn build_with_params(&self, _params: QuerierParams) -> Arc<dyn Querier> {
        Arc::new(self.clone())
    }
}

struct FakeRwClient;

impl RemoteWriter for FakeRwClient {
    fn push(&self, _s: TimeSeries) -> Result<()> {
        Ok(())
    }

    fn close(&self) -> Result<()> {
        Ok(())
    }
}

/// The settings of a replay on 2021-01-01.
struct Replay {
    to: &'static str,
    max_datapoints: i64,
    rule_concurrency: i64,
    rules_delay_ms: u64,
}

impl Replay {
    #[track_caller]
    fn check(&self, groups: Vec<GroupConfig>, registry: Registry, want: usize) {
        let _attempts = REPLAY_RULE_RETRY_ATTEMPTS.change(1);
        let _delay = REPLAY_RULES_DELAY.change(std::time::Duration::from_millis(self.rules_delay_ms));
        let _from = REPLAY_FROM.change("2021-01-01T12:00:00.000Z".to_owned());
        let _to = REPLAY_TO.change(format!("2021-01-01T{}.000Z", self.to));
        let _concurrency = RULE_EVALUATION_CONCURRENCY.change(self.rule_concurrency);
        let _max_datapoints = REPLAY_MAX_DATAPOINTS.change(self.max_datapoints);
        let (total, _) = super::super::replay::replay(&groups, &FakeReplayQuerier(registry), &FakeRwClient).unwrap();
        assert_eq!(total, want);
    }
}

const FIRST: &str = "12:00:00+12:01:00";
const SECOND: &str = "12:01:00+12:02:00";
const THIRD: &str = "12:02:00+12:02:30";

#[test]
fn replay() {
    let _lock = lock_globals();
    let default = || Replay { to: "12:02:30", max_datapoints: 1, rule_concurrency: 1, rules_delay_ms: 1 };
    let single = |rule: RuleConfig| group("", vec![rule]);

    // one rule + one response
    Replay { to: "12:02:00", max_datapoints: 10, ..default() }.check(
        vec![single(record("foo", "sum(up)"))],
        &[("sum(up)", &[("12:00:00+12:02:00", &[1])])],
        1,
    );

    // one rule + multiple responses
    default().check(
        vec![single(record("foo", "sum(up)"))],
        &[("sum(up)", &[(FIRST, &[1]), (SECOND, &[]), (THIRD, &[1])])],
        2,
    );

    // datapoints per step
    Replay { to: "15:02:30", max_datapoints: 60, ..default() }.check(
        vec![GroupConfig { interval: Some(Duration::MINUTE), ..single(record("foo", "sum(up)")) }],
        &[(
            "sum(up)",
            &[
                ("12:00:00+13:00:00", &[1, 2]),
                ("13:00:00+14:00:00", &[1]),
                ("14:00:00+15:00:00", &[]),
                ("15:00:00+15:02:30", &[]),
            ],
        )],
        3,
    );

    // multiple recording rules + multiple responses
    default().check(
        vec![single(record("foo", "sum(up)")), single(record("bar", "max(up)"))],
        &[
            ("sum(up)", &[(FIRST, &[1, 2]), (SECOND, &[]), (THIRD, &[])]),
            ("max(up)", &[(FIRST, &[]), (SECOND, &[1, 2]), (THIRD, &[])]),
        ],
        4,
    );

    // multiple alerting rules + multiple responses
    // alerting rule generates two series `ALERTS` and `ALERTS_FOR_STATE` when triggered
    default().check(
        vec![single(alert("foo", "sum(up) > 1")), single(alert("bar", "max(up) < 1"))],
        &[
            ("sum(up) > 1", &[(FIRST, &[1, 2]), (SECOND, &[]), (THIRD, &[])]),
            ("max(up) < 1", &[(FIRST, &[1]), (SECOND, &[]), (THIRD, &[])]),
        ],
        6,
    );

    // multiple recording rules in one group+ multiple responses + concurrency
    let rules = vec![record("foo", "sum(up) > 1"), record("bar", "max(up) < 1")];
    Replay { rules_delay_ms: 0, ..default() }.check(
        vec![GroupConfig { concurrency: 2, ..group("", rules) }],
        &[
            ("sum(up) > 1", &[(FIRST, &[1]), (SECOND, &[1]), (THIRD, &[1])]),
            ("max(up) < 1", &[(FIRST, &[]), (SECOND, &[1]), (THIRD, &[])]),
        ],
        4,
    );

    // single rule + rule concurrency
    Replay { rule_concurrency: 3, ..default() }.check(
        vec![single(record("foo-concurrent", "sum(up)"))],
        &[("sum(up)", &[(FIRST, &[]), (SECOND, &[1]), (THIRD, &[])])],
        1,
    );

    // multiple rules + rule concurrency + group concurrency
    let for_ = Some(Duration::from_secs(30));
    let rules = vec![
        RuleConfig { for_, ..alert("foo-group-single-concurrent", "sum(up) > 1") },
        alert("bar-group-single-concurrent", "max(up) < 1"),
    ];
    Replay { rule_concurrency: 3, rules_delay_ms: 0, ..default() }.check(
        vec![GroupConfig { concurrency: 2, ..group("", rules) }],
        &[
            ("sum(up) > 1", &[(FIRST, &[1_609_502_460]), (SECOND, &[1_609_502_520]), (THIRD, &[1_609_502_580])]),
            ("max(up) < 1", &[(FIRST, &[1_609_502_460]), (SECOND, &[1_609_502_520]), (THIRD, &[])]),
        ],
        10,
    );

    // rule with wrong expression won't break the other rule with continueWithExecutionErr
    let groups = || vec![single(record("foo", "sum(up)")), single(record("bar", "up ++"))];
    let registry: Registry = &[("sum(up)", &[(FIRST, &[1, 2]), (SECOND, &[]), (THIRD, &[])])];
    {
        let _continue = CONTINUE_WITH_EXECUTION_ERR.change(true);
        default().check(groups(), registry, 2);
    }

    // Go exits here, so it has no test for it.
    let _from = REPLAY_FROM.change("2021-01-01T12:00:00Z".to_owned());
    let _to = REPLAY_TO.change("2021-01-01T12:02:30Z".to_owned());
    let _max_datapoints = REPLAY_MAX_DATAPOINTS.change(1);
    let _delay = REPLAY_RULES_DELAY.change(std::time::Duration::ZERO);
    let err = super::super::replay::replay(&groups(), &FakeReplayQuerier(registry), &FakeRwClient).unwrap_err();
    assert!(format!("{err:#}").starts_with("rule \"bar\": "), "{err:#}");
}
