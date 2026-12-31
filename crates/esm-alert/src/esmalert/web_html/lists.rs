//! The lists of alerts and notifiers, and the controls of lists.
use std::collections::BTreeMap;

use esm_gotemplate::time::RFC3339;

use super::{Page, PageContext, footer, header};
use crate::notifier::{Target, TargetType};
use crate::rule::{ApiAlert, GroupAlerts};

/// The states to filter by with their titles and icons.
const STATE_FILTERS: [(&str, &str, &str); 3] =
    [("", "All", "all"), ("nomatch", "No Match", "nomatch"), ("unhealthy", "Unhealthy", "unhealthy")];

/// The title and the icon of the state.
fn state_filter(state: &str) -> (&'static str, &'static str) {
    let filter = STATE_FILTERS.iter().find(|(key, _, _)| *key == state);
    filter.map_or(("", ""), |(_, title, icon)| (*title, *icon))
}

pub(super) fn controls(o: &mut Page, prefix: &str, state: Option<&str>, search: bool) {
    o.text(
        r#"
    <div class="btn-toolbar mb-3" role="toolbar">
        <div class="d-flex gap-2 justify-content-between w-100">
            <div class="d-flex gap-2 align-items-center">
                <a class="btn btn-outline-dark d-flex align-items-center" role="button" onclick="actionAll(true)">
                    <span class="d-none d-md-block">Collapse All</span>
                    <svg class="d-md-none" height="20" width="20">
                        <use href=""#,
    );
    o.escaped(prefix);
    o.text(
        r#"static/icons/icons.svg#collapse"/>
                    </svg>
                </a>
                <a class="btn btn-outline-dark d-flex align-items-center" role="button" onclick="actionAll(false)">
                    <span class="d-none d-md-block">Expand All</span>
                    <svg class="d-md-none" width="20" height="20">
                        <use href=""#,
    );
    o.escaped(prefix);
    o.text(
        r#"static/icons/icons.svg#expand"/>
                    </svg>
                </a>
                "#,
    );
    if let Some(state) = state {
        let (current_text, current_icon) = state_filter(state);
        o.text(
            r#"
                    <span class="d-none d-md-inline-block">Filter by status:</span>
                    <svg class="d-md-none" width="20" height="20">
                        <use href=""#,
        );
        o.escaped(prefix);
        o.text(r#"static/icons/icons.svg#state">
                    </svg>
                    <div class="dropdown">
                        <button
                            class="btn btn-outline-dark dropdown-toggle d-flex justify-content-between align-items-center"
                            type="button"
                            data-bs-toggle="dropdown"
                            aria-expanded="false"
                        >
                            <span class="d-none d-md-inline-block">"#);
        o.escaped(current_text);
        o.text(
            r#"</span>
                            <svg class="d-md-none" width="22" height="22">
                                <use href=""#,
        );
        o.escaped(prefix);
        o.text("static/icons/icons.svg#");
        o.escaped(current_icon);
        o.text(
            r#""/>
                            </svg>
                        </button>
                        <ul class="dropdown-menu">
                            "#,
        );
        for (key, title, icon) in STATE_FILTERS {
            o.text(
                "
                                ",
            );
            if title != current_text {
                o.text(
                    r#"
                                    <li>
                                        <a class="dropdown-item" onclick="groupForState('"#,
                );
                o.escaped(key);
                o.text(
                    r#"')">
                                            <span class="d-none d-md-inline-block">"#,
                );
                o.escaped(title);
                o.text(
                    r#"</span>
                                            <svg class="d-md-none" width="22" height="22">
                                                <use href=""#,
                );
                o.escaped(prefix);
                o.text("static/icons/icons.svg#");
                o.escaped(icon);
                o.text(
                    r#""/>
                                            </svg>
                                        </a>
                                    </li>
                                "#,
                );
            }
            o.text(
                "
                            ",
            );
        }
        o.text(
            "
                        </ul>
                    </div>
                ",
        );
    }
    o.text(
        "
            </div>
            ",
    );
    if search {
        o.text(
            r#"
                <div class="input-group flex-grow-1 justify-content-end">
                    <span class="input-group-text">
                        <svg height="25" width="20">
                            <use href=""#,
        );
        o.escaped(prefix);
        o.text(
            r#"static/icons/icons.svg#search">
                        </svg>
                    </span>
                    <input id="search" placeholder="Filter by group, rule or labels" type="text" class="form-control"/>
                </div>
            "#,
        );
    }
    o.text(
        "
        </div>
    </div>
",
    );
}

pub fn list_alerts(p: &PageContext, group_alerts: &[GroupAlerts]) -> String {
    let mut page = Page::default();
    let o = &mut page;
    let prefix = p.prefix.as_str();
    o.text(
        "
    ",
    );
    o.text(
        "
    ",
    );
    header(o, p, "Alerts");
    o.text(
        "
    ",
    );
    controls(o, prefix, None, true);
    o.text(
        "
    ",
    );
    if !group_alerts.is_empty() {
        o.text(
            "
         ",
        );
        for ga in group_alerts {
            o.text(
                "
             ",
            );
            let g = &ga.group;
            let mut alerts_by_rule: BTreeMap<&str, Vec<&ApiAlert>> = BTreeMap::new();
            for alert in &ga.alerts {
                alerts_by_rule.entry(&alert.rule_id).or_default().push(alert);
            }
            o.text(
                r#"
             <div class="w-100 flex-column vm-group alert-danger">
                 <span id="group-"#,
            );
            o.escaped(&g.id);
            o.text(
                r##"" class="d-flex justify-content-between">
                     <a href="#group-"##,
            );
            o.escaped(&g.id);
            o.text(r#"">"#);
            o.escaped(&g.name);
            if g.kind != "prometheus" {
                o.text(" (");
                o.escaped(&g.kind);
                o.text(")");
            }
            o.text(
                r##"</a>
                     <span
                         class="flex-grow-1 d-flex justify-content-end"
                         role="button"
                         data-bs-toggle="collapse"
                         data-bs-target="#item-"##,
            );
            o.escaped(&g.id);
            o.text(
                r#""
                     >
                         <span class="badge bg-danger" title="Number of active alerts">"#,
            );
            o.shown(ga.alerts.len());
            o.text(
                r##"</span>
                     </span>
                 </span>
                 <span>
                     <span
                         class="fs-6 text-start w-100 fw-lighter"
                         role="button" 
                         data-bs-toggle="collapse"
                         data-bs-target="#item-"##,
            );
            o.escaped(&g.id);
            o.text(
                r#""
                     >"#,
            );
            o.escaped(&g.file);
            o.text(
                r#"</span>
                 </span>
                 <div class="collapse" id="item-"#,
            );
            o.escaped(&g.id);
            o.text(
                r#"">
                     "#,
            );
            for alerts in alerts_by_rule.values() {
                o.text(
                    "
                         ",
                );
                let default_alert = alerts[0];
                o.text(
                    r#"
                         <br>
                         <div class="vm-item">
                             <b>alert:</b> "#,
                );
                o.escaped(&default_alert.name);
                o.text(" (");
                o.shown(alerts.len());
                o.text(
                    r#")
                             | <span><a target="_blank" href=""#,
                );
                o.escaped(&default_alert.source_link);
                o.text(
                    r#"">Source</a></span>
                             <br>
                             <b>expr:</b><code><pre>"#,
                );
                o.escaped(&default_alert.expression);
                o.text(
                    r#"</pre></code>
                             <table class="table table-striped table-hover table-sm">
                                 <thead>
                                     <tr>
                                         <th scope="col">Labels</th>
                                         <th scope="col">State</th>
                                         <th scope="col">Active at</th>
                                         <th scope="col">Value</th>
                                         <th scope="col">Link</th>
                                     </tr>
                                 </thead>
                                 <tbody>
                                     "#,
                );
                for ar in alerts {
                    o.text(
                        "
                                         <tr>
                                             <td>
                                                 ",
                    );
                    for k in default_alert.labels.keys() {
                        o.text(
                            r#"
                                                     <span class="ms-1 badge bg-primary label">"#,
                        );
                        o.escaped(k);
                        o.text("=");
                        o.escaped(ar.labels.get(k).map_or("", String::as_str));
                        o.text(
                            "</span>
                                                 ",
                        );
                    }
                    o.text(
                        "
                                             </td>
                                             <td>",
                    );
                    badge_state(o, &ar.state);
                    o.text(
                        "</td>
                                             <td>
                                                 ",
                    );
                    o.escaped(&ar.active_at.format(RFC3339));
                    o.text(
                        "
                                                 ",
                    );
                    if ar.restored {
                        badge_restored(o);
                    }
                    o.text(
                        "
                                                 ",
                    );
                    if ar.stabilizing {
                        badge_stabilizing(o);
                    }
                    o.text(
                        "
                                             </td>
                                             <td>",
                    );
                    o.escaped(&ar.value);
                    o.text(
                        r#"</td>
                                             <td><a href=""#,
                    );
                    o.escaped(&format!("{prefix}{}", ar.web_link()));
                    o.text(
                        r#"">Details</a></td>
                                         </tr>
                                     "#,
                    );
                }
                o.text(
                    "
                                 </tbody>
                             </table>
                         </div>
                     ",
                );
            }
            o.text(
                "
                 </div>
             </div>
         ",
            );
        }
        o.text(
            "
     ",
        );
    } else {
        o.text(
            "
         <div>
             <p>No active alerts...</p>
         </div>
     ",
        );
    }
    o.text(
        "
     ",
    );
    footer(o);
    o.text(
        "
",
    );
    page.0
}

pub fn list_targets(p: &PageContext, targets: &BTreeMap<TargetType, Vec<Target>>) -> String {
    let mut page = Page::default();
    let o = &mut page;
    let prefix = p.prefix.as_str();
    o.text(
        "
    ",
    );
    o.text(
        "
    ",
    );
    header(o, p, "Notifiers");
    o.text(
        "
    ",
    );
    controls(o, prefix, None, false);
    o.text(
        "
    ",
    );
    if !targets.is_empty() {
        o.text(
            "
        ",
        );
        o.text(
            "
        ",
        );
        for (kind, ns) in targets {
            o.text(
                "
            ",
            );
            let kind = kind.to_string();
            o.text(
                r#"
            <div class="w-100 flex-column">
                <span class="d-flex justify-content-between" id="group-"#,
            );
            o.escaped(&kind);
            o.text(
                r##"">
                    <a href="#group-"##,
            );
            o.escaped(&kind);
            o.text(r#"">"#);
            o.escaped(&kind);
            o.text(" (");
            o.shown(ns.len());
            o.text(
                r##")</a>
                    <span
                        class="flex-grow-1"
                        role="button"
                        data-bs-toggle="collapse"
                        data-bs-target="#item-"##,
            );
            o.escaped(&kind);
            o.text(
                r#""
                    ></span>
                </span>
                <div id="item-"#,
            );
            o.escaped(&kind);
            o.text(
                r#"" class="collapse show">
                    <table class="table table-striped table-hover table-sm">
                        <thead>
                            <tr>
                                <th scope="col">Labels</th>
                                <th scope="col">Address</th>
                            </tr>
                        </thead>
                        <tbody>
                            "#,
            );
            for n in ns {
                o.text(
                    "
                                <tr>
                                    <td>
                                        ",
                );
                for l in &n.labels.labels {
                    o.text(
                        r#"
                                            <span class="ms-1 badge bg-primary">"#,
                    );
                    o.escaped(&String::from_utf8_lossy(&l.name));
                    o.text("=");
                    o.escaped(&String::from_utf8_lossy(&l.value));
                    o.text(
                        "</span>
                                        ",
                    );
                }
                o.text(
                    "
                                    </td>
                                    <td>",
                );
                o.escaped(&n.notifier.addr());
                o.text(
                    "</td>
                                </tr>
                            ",
                );
            }
            o.text(
                "
                        </tbody>
                    </table>
                </div>
            </div>
        ",
            );
        }
        o.text(
            "
    ",
        );
    } else {
        o.text(
            "
        <div>
            <p>No targets...</p>
        </div>
    ",
        );
    }
    o.text(
        "
    ",
    );
    footer(o);
    o.text(
        "
",
    );
    page.0
}

fn badge_state(o: &mut Page, state: &str) {
    o.text(
        "
",
    );
    let badge_class = if state == "firing" { "bg-danger" } else { "bg-warning text-dark" };
    o.text(
        r#"
<span class="badge "#,
    );
    o.escaped(badge_class);
    o.text(r#"">"#);
    o.escaped(state);
    o.text(
        "</span>
",
    );
}

fn badge_restored(o: &mut Page) {
    o.text(r#"
<span class="badge bg-warning text-dark" title="Alert state was restored after the service restart from remote storage">restored</span>
"#);
}

fn badge_stabilizing(o: &mut Page) {
    o.text(
        r#"
<span class="badge bg-warning text-dark" title="This firing state is kept because of "#,
    );
    o.text("`");
    o.text("keep_firing_for");
    o.text("`");
    o.text(
        r#"">stabilizing</span>
"#,
    );
}
