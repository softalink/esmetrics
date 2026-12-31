//! The query args which select groups, rules and alerts.
use std::collections::BTreeMap;

use esm_http::httpserver::Request;
use esm_http::httputil::get_bool;
use esm_http::url::Values;
use esm_runtime::gofmt::Quoted;
use metricsql::{Expr, LabelFilter};

use super::web::{ApiError, bad_request};
use crate::config::supported_type;
use crate::rule::{ApiRule, Group, TYPE_ALERTING, TYPE_RECORDING};

/// Grafana uses `recovering`, `noData`, `normal` and `error`. vmalert doesn't know the first one. The others are aliases
/// of `nomatch`, `inactive` and `unhealthy`.
const RULE_STATES: [&str; 10] =
    ["ok", "nomatch", "inactive", "firing", "pending", "unhealthy", "recovering", "noData", "normal", "error"];

/// Any of the lists of filters has to match.
type Matches = Vec<Vec<LabelFilter>>;

fn all(form: &Values, name: &str) -> Vec<String> {
    form.get_all(name).map(str::to_owned).collect()
}

#[derive(Default)]
pub(super) struct GroupsFilter {
    group_names: Vec<String>,
    files: Vec<String>,
    datasource_type: String,
}

impl GroupsFilter {
    fn new(form: &Values) -> Result<Self, ApiError> {
        let datasource_type = form.get("datasource_type").to_owned();
        if !datasource_type.is_empty() && !supported_type(&datasource_type) {
            let shown = Quoted(&datasource_type);
            return Err(bad_request(format!(r#"invalid parameter "datasource_type": not supported value {shown}"#)));
        }
        Ok(Self { group_names: all(form, "rule_group[]"), files: all(form, "file[]"), datasource_type })
    }

    pub fn matches(&self, group: &Group) -> bool {
        (self.group_names.is_empty() || self.group_names.contains(&group.name))
            && (self.files.is_empty() || self.files.contains(&group.file))
            && (self.datasource_type.is_empty() || self.datasource_type == group.kind.to_string())
    }
}

pub(super) fn parse_matches(selectors: &[String]) -> Result<Matches, ApiError> {
    let invalid = |e: String| bad_request(format!(r#"invalid parameter "match[]": {e}"#));
    let mut matches = Vec::new();
    for s in selectors {
        let expr = metricsql::parse(s).map_err(|e| invalid(format!("failed to parse {}: {e:#}", Quoted(s))))?;
        let Expr::Metric(metric) = expr else {
            return Err(invalid(format!("expecting metricSelector; got {}", Quoted(&expr.to_string()))));
        };
        if metric.label_filterss.is_empty() {
            return Err(invalid("labelFilterss cannot be empty".to_owned()));
        }
        matches.extend(metric.label_filterss);
    }
    Ok(matches)
}

fn is_filter_match(labels: &BTreeMap<String, String>, filter: &LabelFilter) -> bool {
    let name = String::from_utf8_lossy(&filter.label);
    let value = labels.get(name.as_ref()).map_or("", String::as_str);
    if !filter.is_regexp {
        return (value.as_bytes() == filter.value) != filter.is_negative;
    }
    let re = metricsql::compile_regexp_anchored(&String::from_utf8_lossy(&filter.value));
    re.is_ok_and(|re| re.is_match(value) != filter.is_negative)
}

fn are_labels_match(labels: &BTreeMap<String, String>, matches: &Matches) -> bool {
    matches.is_empty() || matches.iter().any(|filters| filters.iter().all(|f| is_filter_match(labels, f)))
}

pub(super) struct AlertsFilter {
    pub groups: GroupsFilter,
    matches: Matches,
}

impl AlertsFilter {
    pub fn new(r: &mut Request) -> Result<Self, ApiError> {
        let form = r.form();
        Ok(Self { groups: GroupsFilter::new(form)?, matches: parse_matches(&all(form, "match[]"))? })
    }

    pub fn matches(&self, labels: &BTreeMap<String, String>) -> bool {
        are_labels_match(labels, &self.matches)
    }
}

/// See <https://prometheus.io/docs/prometheus/latest/querying/api/#rules>
#[derive(Default)]
pub(super) struct RulesFilter {
    pub groups: GroupsFilter,
    pub rule_names: Vec<String>,
    pub rule_type: Option<&'static str>,
    pub exclude_alerts: bool,
    pub states: Vec<String>,
    /// The number of groups on a page; 0 without paging.
    pub max_groups: usize,
    /// Starts with 1; 0 if it isn't given.
    pub page_num: usize,
    pub search: String,
    pub matches: Matches,
    /// Whether to use the states which only the UI of vmalert knows.
    pub extended_states: bool,
}

fn parse_states(form: &Values) -> Result<Vec<String>, ApiError> {
    let mut states = all(form, "state");
    if states.is_empty() {
        states = all(form, "filter");
    }
    let states = states.iter().flat_map(|s| s.split(',')).filter(|s| !s.is_empty());
    let parse = |s: &str| {
        if !RULE_STATES.contains(&s) {
            let shown = Quoted(s);
            return Err(bad_request(format!(r#"invalid parameter "state": contains not supported value {shown}"#)));
        }
        Ok(match s {
            "noData" => "nomatch",
            "normal" => "inactive",
            "error" => "unhealthy",
            s => s,
        }
        .to_owned())
    };
    states.map(parse).collect()
}

fn parse_positive(form: &Values, name: &str) -> Result<usize, ApiError> {
    let s = form.get(name);
    if s.is_empty() {
        return Ok(0);
    }
    let n = s.parse().ok().filter(|n| *n > 0 && *n <= i64::MAX as usize);
    n.ok_or_else(|| bad_request(format!(r#""{name}" is expected to be a positive number, found {}"#, Quoted(s))))
}

impl RulesFilter {
    pub fn new(r: &mut Request) -> Result<Self, ApiError> {
        let (exclude_alerts, extended_states) = (get_bool(r, "exclude_alerts"), get_bool(r, "extended_states"));
        let form = r.form();
        let groups = GroupsFilter::new(form)?;
        let rule_type = match form.get("type") {
            "" => None,
            "alert" => Some(TYPE_ALERTING),
            "record" => Some(TYPE_RECORDING),
            s => return Err(bad_request(format!(r#"invalid parameter "type": not supported value {}"#, Quoted(s)))),
        };
        let matches = parse_matches(&all(form, "match[]"))?;
        let states = parse_states(form)?;
        if !form.get("page_num").is_empty() && form.get("group_limit").is_empty() {
            let e = r#""group_limit" needs to be present in order to paginate over the groups"#;
            return Err(bad_request(e.to_owned()));
        }
        Ok(Self {
            groups,
            rule_names: all(form, "rule_name[]"),
            rule_type,
            exclude_alerts,
            states,
            page_num: parse_positive(form, "page_num")?,
            max_groups: parse_positive(form, "group_limit")?,
            search: form.get("search").to_lowercase(),
            matches,
            extended_states,
        })
    }

    pub fn matches_rule(&self, r: &ApiRule) -> bool {
        self.rule_type.is_none_or(|t| t == r.kind)
            && (self.rule_names.is_empty() || self.rule_names.contains(&r.name))
            && are_labels_match(&r.labels, &self.matches)
            && (self.states.is_empty() || self.states.contains(&r.state))
    }

    /// Whether the search text, if there is one, is a part of `s`.
    pub fn is_found(&self, s: &str) -> bool {
        self.search.is_empty() || s.to_lowercase().contains(&self.search)
    }
}
