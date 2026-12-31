//! The HTTP API and the web UI.
use std::io::Write;
use std::sync::Arc;

use anyhow::anyhow;
use esm_http::httpserver::{self, Request, ResponseWriter, with_status_code};
use esm_runtime::gofmt::Quoted;
use esm_runtime::{infof, procutil};

use super::filters::{AlertsFilter, RulesFilter};
use super::flags::RELOAD_AUTH_KEY;
use super::manager::Manager;
use super::reload::last_config_error;
use super::web_html::{self, PageContext};
use crate::esmalertutil::prefix;
use crate::json::{self, Object};
use crate::notifier;
use crate::rule::{
    ApiAlert, ApiGroup, ApiRule, Group, GroupAlerts, PARAM_ALERT_ID, PARAM_GROUP_ID, PARAM_RULE_ID, TYPE_ALERTING,
};

/// The links are relative, since clients such as Grafana use them, also through vmselect.
pub(super) const API_LINKS: [(&str, &str); 6] = [
    ("api/v1/rules", "list all loaded groups and rules"),
    ("api/v1/alerts", "list all active alerts"),
    ("api/v1/notifiers", "list all notifiers"),
    ("api/v1/alert?group_id=<int>&alert_id=<int>", "get alert status by group and alert ID"),
    ("api/v1/rule?group_id=<int>&rule_id=<int>", "get rule status by group and rule ID"),
    ("api/v1/group?group_id=<int>", "get group status by group ID"),
];

pub(super) const SYSTEM_LINKS: [(&str, &str); 4] = [
    ("vmalert/groups", "UI"),
    ("flags", "command-line flags"),
    ("metrics", "list of application metrics"),
    ("-/reload", "reload configuration"),
];

pub(super) struct NavItem {
    pub name: &'static str,
    pub url: &'static str,
    pub icon: &'static str,
}

pub(super) const NAV_ITEMS: [NavItem; 5] = [
    NavItem { name: "esmalert", url: "../vmalert", icon: "esm" },
    NavItem { name: "Groups", url: "groups", icon: "" },
    NavItem { name: "Alerts", url: "alerts", icon: "" },
    NavItem { name: "Notifiers", url: "notifiers", icon: "" },
    NavItem { name: "Docs", url: "https://docs.victoriametrics.com/victoriametrics/vmalert/", icon: "" },
];

/// The name, the content type and the content of the static files.
const STATIC_FILES: [(&str, &str, &[u8]); 5] = [
    ("css/bootstrap.min.css", "text/css; charset=utf-8", include_bytes!("../../static/css/bootstrap.min.css")),
    ("css/custom.css", "text/css; charset=utf-8", include_bytes!("../../static/css/custom.css")),
    ("icons/icons.svg", "image/svg+xml", include_bytes!("../../static/icons/icons.svg")),
    (
        "js/bootstrap.bundle.min.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../../static/js/bootstrap.bundle.min.js"),
    ),
    ("js/custom.js", "text/javascript; charset=utf-8", include_bytes!("../../static/js/custom.js")),
];

/// An error with the status code of the response.
#[derive(Debug)]
pub(super) struct ApiError {
    message: String,
    status: u16,
}

pub(super) fn bad_request(message: String) -> ApiError {
    ApiError { message, status: 400 }
}

fn not_found(e: &anyhow::Error) -> ApiError {
    ApiError { message: format!("{e:#}"), status: 404 }
}

/// Whether the path verifies `-reloadAuthKey` on its own.
pub(super) fn is_auth_key_protected_path(path: &str) -> bool {
    path == "/-/reload"
}

/// `/api/v1/rules`.
#[derive(Default)]
pub(super) struct ListGroups {
    page: usize,
    total_pages: usize,
    total_groups: usize,
    total_rules: usize,
    pub groups: Vec<ApiGroup>,
}

impl ListGroups {
    pub fn to_json(&self) -> String {
        let data = Object::new().raw("groups", json::array(self.groups.iter().map(ApiGroup::to_json))).finish();
        let count = |o: Object, name: &str, n: usize| o.raw_if(n != 0, name, n);
        let o = Object::new().str("status", "success");
        let o = count(o, "page", self.page);
        let o = count(o, "total_pages", self.total_pages);
        let o = count(o, "total_groups", self.total_groups);
        count(o, "total_rules", self.total_rules).raw("data", data).finish()
    }
}

/// The unsigned integer in the parameter.
fn id_param(r: &mut Request, name: &str) -> Result<u64, ApiError> {
    let s = r.form_value(name);
    // Rust accepts a sign, unlike Go.
    let id = if s.starts_with('+') { None } else { s.parse().ok() };
    id.ok_or_else(|| {
        let reason = if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
            "value out of range"
        } else {
            "invalid syntax"
        };
        bad_request(format!("failed to read \"{name}\" param: strconv.ParseUint: parsing {}: {reason}", Quoted(s)))
    })
}

fn send_html(w: &mut ResponseWriter, page: &str) {
    w.set_header("Content-Type", "text/html; charset=utf-8");
    // The client may be gone.
    let _ = w.write_all(page.as_bytes());
}

fn send_html_error(w: &mut ResponseWriter, r: &mut Request, e: ApiError) {
    httpserver::errorf(w, r, &with_status_code(anyhow!(e.message), e.status));
}

fn send_json(w: &mut ResponseWriter, r: &mut Request, result: Result<String, ApiError>) {
    w.set_header("Content-Type", "application/json");
    match result {
        Ok(data) => {
            // The client may be gone.
            let _ = w.write_all(data.as_bytes());
        }
        Err(e) => {
            let text = format!(r#"{{"error":{},"errorType":{}}}"#, Quoted(&e.message), e.status);
            httpserver::errorf(w, r, &with_status_code(anyhow!(text), e.status));
        }
    }
}

pub(super) struct RequestHandler {
    manager: Arc<Manager>,
}

impl RequestHandler {
    pub fn new(manager: Arc<Manager>) -> Self {
        Self { manager }
    }

    /// Returns false for unknown paths.
    pub fn handle(&self, w: &mut ResponseWriter, r: &mut Request) -> bool {
        let path = r.path().to_owned();
        if let Some(name) = path.strip_prefix("/vmalert/static") {
            serve_static(w, name);
            return true;
        }
        let api_path = path.strip_prefix("/vmalert").unwrap_or(&path);
        match api_path {
            "/api/v1/notifiers" => send_json(w, r, Ok(list_notifiers())),
            "/api/v1/rules" => {
                let result = RulesFilter::new(r).and_then(|f| self.list_groups(&f));
                send_json(w, r, result);
            }
            "/api/v1/alerts" => {
                let result = AlertsFilter::new(r).map(|f| self.list_alerts(&f));
                send_json(w, r, result);
            }
            "/api/v1/alert" => {
                let result = self.get_alert(r).map(|a| a.to_json());
                send_json(w, r, result);
            }
            "/api/v1/rule" => {
                let result = self.get_rule(r).map(|r| r.to_json_with_updates());
                send_json(w, r, result);
            }
            "/api/v1/group" => {
                let result = self.get_group(r).map(|g| g.to_json());
                send_json(w, r, result);
            }
            _ if path == "/-/reload" => reload(w, r),
            _ => return self.handle_page(w, r, &path),
        }
        true
    }

    fn handle_page(&self, w: &mut ResponseWriter, r: &mut Request, path: &str) -> bool {
        let config_error = last_config_error();
        let page = PageContext { prefix: prefix(path), config_error: config_error.as_deref() };
        let result = match path {
            "/" | "/vmalert" | "/vmalert/" => {
                if r.method != "GET" {
                    httpserver::errorf(w, r, &anyhow!("path {} supports only GET method", Quoted(path)));
                    return true;
                }
                Ok(web_html::welcome(&page, !r.header("X-Forwarded-For").is_empty()))
            }
            "/vmalert/alerts" => Ok(web_html::list_alerts(&page, &self.group_alerts())),
            "/vmalert/alert" => self.get_alert(r).map(|a| web_html::alert(&page, &a)),
            "/vmalert/rule" => self.get_rule(r).map(|r| web_html::rule(&page, &r)),
            // `/rules` is for the old UI.
            "/vmalert/groups" | "/rules" => RulesFilter::new(r).map(|mut f| {
                // The page can filter by a single state only.
                f.states.drain(1.min(f.states.len())..);
                f.extended_states = true;
                let state = f.states.first().cloned().unwrap_or_default();
                web_html::list_groups(&page, &self.groups(&f).groups, &state)
            }),
            "/vmalert/notifiers" => Ok(web_html::list_targets(&page, &notifier::get_targets().unwrap_or_default())),
            _ => return false,
        };
        match result {
            Ok(page) => send_html(w, &page),
            Err(e) => send_html_error(w, r, e),
        }
        true
    }

    fn get_group(&self, r: &mut Request) -> Result<ApiGroup, ApiError> {
        self.manager.group_api(id_param(r, PARAM_GROUP_ID)?).map_err(|e| not_found(&e))
    }

    fn get_rule(&self, r: &mut Request) -> Result<ApiRule, ApiError> {
        let (group_id, rule_id) = (id_param(r, PARAM_GROUP_ID)?, id_param(r, PARAM_RULE_ID)?);
        self.manager.rule_api(group_id, rule_id).map_err(|e| not_found(&e))
    }

    fn get_alert(&self, r: &mut Request) -> Result<ApiAlert, ApiError> {
        let (group_id, alert_id) = (id_param(r, PARAM_GROUP_ID)?, id_param(r, PARAM_ALERT_ID)?);
        self.manager.alert_api(group_id, alert_id).map_err(|e| not_found(&e))
    }

    /// The groups sorted by name and file.
    fn sorted_groups(&self) -> Vec<Arc<Group>> {
        let mut groups: Vec<Arc<Group>> = self.manager.groups().into_values().collect();
        groups.sort_by(|a, b| (&a.name, &a.file).cmp(&(&b.name, &b.file)));
        groups
    }

    pub(super) fn groups(&self, f: &RulesFilter) -> ListGroups {
        let mut list = ListGroups::default();
        let mut skipped = f.page_num.saturating_sub(1).saturating_mul(f.max_groups);
        let groups = self.sorted_groups();
        // In Go the number of skipped groups is negative without a page number.
        if skipped >= groups.len() && (f.page_num > 0 || f.max_groups == 0) {
            return list;
        }
        for group in groups.iter().filter(|g| f.groups.matches(g)) {
            let is_group_found = f.is_found(&group.name) || f.is_found(&group.file);
            let mut g = group.to_api();
            let is_empty = g.rules.is_empty();
            let mut rules = Vec::new();
            for mut r in std::mem::take(&mut g.rules) {
                if !is_group_found && !f.is_found(&r.name) {
                    continue;
                }
                // Grafana doesn't support these states, and they aren't a part of the Prometheus API.
                if f.extended_states {
                    r.extend_state();
                }
                if !f.matches_rule(&r) {
                    continue;
                }
                if f.exclude_alerts {
                    r.alerts.clear();
                }
                *g.states.entry(r.state.clone()).or_default() += 1;
                rules.push(r);
            }
            if !is_empty && rules.is_empty() {
                continue;
            }
            if f.max_groups > 0 {
                list.total_groups += 1;
                list.total_rules += rules.len();
            }
            if skipped > 0 {
                skipped -= 1;
            } else if f.max_groups == 0 || list.groups.len() < f.max_groups {
                g.rules = rules;
                list.groups.push(g);
            }
        }
        if f.max_groups > 0 {
            list.page = f.page_num;
            list.total_pages = list.total_groups.div_ceil(f.max_groups).max(1);
        }
        list
    }

    fn list_groups(&self, f: &RulesFilter) -> Result<String, ApiError> {
        let list = self.groups(f);
        if f.page_num > 1 && list.groups.is_empty() {
            return Err(bad_request("page_num exceeds total amount of pages".to_owned()));
        }
        if list.page > list.total_pages {
            let (page, total) = (list.page, list.total_pages);
            return Err(bad_request(format!("page_num={page} exceeds total amount of pages in result={total}")));
        }
        Ok(list.to_json())
    }

    fn group_alerts(&self) -> Vec<GroupAlerts> {
        let with_alerts = |g: Arc<Group>| {
            let group = g.to_api();
            let rules = group.rules.iter().filter(|r| r.kind == TYPE_ALERTING);
            let alerts: Vec<ApiAlert> = rules.flat_map(|r| r.alerts.clone()).collect();
            (!alerts.is_empty()).then_some(GroupAlerts { group, alerts })
        };
        self.sorted_groups().into_iter().filter_map(with_alerts).collect()
    }

    fn list_alerts(&self, f: &AlertsFilter) -> String {
        let groups = self.manager.groups();
        let rules = groups.values().filter(|g| f.groups.matches(g)).flat_map(|g| g.to_api().rules);
        let mut alerts: Vec<ApiAlert> =
            rules.filter(|r| r.kind == TYPE_ALERTING).flat_map(|r| r.alerts).filter(|a| f.matches(&a.labels)).collect();
        alerts.sort_by(|a, b| a.id.cmp(&b.id));
        list_response("alerts", json::array(alerts.iter().map(ApiAlert::to_json)))
    }
}

/// `{"status":"success","data":{"<name>":<items>}}`
fn list_response(name: &str, items: String) -> String {
    let data = Object::new().raw(name, items).finish();
    Object::new().str("status", "success").raw("data", data).finish()
}

fn list_notifiers() -> String {
    let target = |t: &notifier::Target| {
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        let labels = t.labels.labels.iter().map(|l| (text(&l.name), text(&l.value))).collect();
        Object::new()
            .str("address", &t.notifier.addr())
            .raw("labels", json::string_map(&labels))
            .str("lastError", &t.notifier.last_error())
            .finish()
    };
    let targets = notifier::get_targets().unwrap_or_default();
    let notifiers = targets.iter().map(|(kind, targets)| {
        Object::new().str("kind", &kind.to_string()).raw("targets", json::array(targets.iter().map(target))).finish()
    });
    list_response("notifiers", json::array(notifiers))
}

fn reload(w: &mut ResponseWriter, r: &mut Request) {
    if httpserver::check_auth_flag(w, r, &RELOAD_AUTH_KEY.get()) {
        infof!("api config reload was called, sending sighup");
        procutil::self_sighup();
        w.write_header(200);
    }
}

fn serve_static(w: &mut ResponseWriter, name: &str) {
    let file = name.strip_prefix('/').and_then(|name| STATIC_FILES.iter().find(|(n, _, _)| *n == name));
    let Some((_, content_type, content)) = file else { return w.error("404 page not found", 404) };
    w.set_header("Content-Type", content_type);
    // The client may be gone.
    let _ = w.write_all(content);
}
