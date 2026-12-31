//! The list of groups.
use esm_gotemplate::time::Time;
use esm_runtime::gofmt::format_g;

use super::lists::controls;
use super::{Page, PageContext, footer, header};
use crate::rule::{ApiGroup, ApiRule, TYPE_ALERTING};

pub fn list_groups(p: &PageContext, groups: &[ApiGroup], state: &str) -> String {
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
    header(o, p, "Groups");
    o.text(
        "
        ",
    );
    controls(o, prefix, Some(state), true);
    o.text(
        "
        ",
    );
    if !groups.is_empty() {
        o.text(
            "
            ",
        );
        for g in groups {
            let count = |state: &str| g.states.get(state).copied().unwrap_or(0);
            o.text(
                r#"
                <div id="group-"#,
            );
            o.escaped(&g.id);
            o.text(r#"" class="w-100 border-0 flex-column vm-group"#);
            if count("unhealthy") > 0 {
                o.text(" alert-danger");
            }
            o.text(
                r##"">
                    <span class="d-flex justify-content-between">
                        <a
                            class="vm-group-search"
                            href="#group-"##,
            );
            o.escaped(&g.id);
            o.text(
                r#""
                        >"#,
            );
            o.escaped(&g.name);
            if g.kind != "prometheus" {
                o.text(" (");
                o.escaped(&g.kind);
                o.text(")");
            }
            o.text(" (every ");
            o.shown(format_args!("{:.0}", g.interval));
            o.text(
                r##"s) #</a>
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
                            <span class="d-flex gap-2">
                                "#,
            );
            if count("inactive") > 0 {
                o.text(r#"<span class="badge bg-light text-success border border-success" title="None of the alert instances is in a pending or firing state">"#);
                o.shown(count("inactive"));
                o.text(" inactive</span> ");
            }
            o.text(
                "
                                ",
            );
            if count("pending") > 0 {
                o.text(r#"<span class="badge bg-warning text-dark" title="At least one alert instance is pending">"#);
                o.shown(count("pending"));
                o.text(" pending</span> ");
            }
            o.text(
                "
                                ",
            );
            if count("firing") > 0 {
                o.text(r#"<span class="badge bg-danger" title="At least one alert instance is firing">"#);
                o.shown(count("firing"));
                o.text(" firing</span> ");
            }
            o.text(
                "
                                ",
            );
            if count("ok") > 0 {
                o.text(r#"<span class="badge bg-success" title="Recording rule last evaluation succeeded">"#);
                o.shown(count("ok"));
                o.text(" ok</span>");
            }
            o.text(
                "
                                ",
            );
            if count("unhealthy") > 0 {
                o.text(r#"<span class="badge bg-danger" title="Last evaluation failed with an error">"#);
                o.shown(count("unhealthy"));
                o.text(" unhealthy</span> ");
            }
            o.text(
                "
                                ",
            );
            if count("nomatch") > 0 {
                o.text(r#"<span class="badge bg-warning" title="Rule expression matched no time series">"#);
                o.shown(count("nomatch"));
                o.text(" nomatch</span> ");
            }
            o.text(
                r##"
                            </span>
                        </span>
                    </span>
                    <span
                        class="d-flex flex-column row-gap-2 mb-2"
                        role="button"
                        data-bs-toggle="collapse"
                        data-bs-target="#item-"##,
            );
            o.escaped(&g.id);
            o.text(
                r#""
                    >
                        <span class="fs-6 text-start vm-group-search w-100 fw-lighter">"#,
            );
            o.escaped(&g.file);
            o.text(
                "</span>
                        ",
            );
            if !g.params.is_empty() {
                o.text(
                    r#"
                            <span class="fs-6 text-start w-100 d-flex justify-content-between fw-lighter">
                                <span>Extra params</span>
                                <span class="d-flex align-items-center gap-2">
                                    "#,
                );
                for param in &g.params {
                    o.text(
                        r#"
                                        <span class="badge bg-primary">"#,
                    );
                    o.escaped(param);
                    o.text(
                        "</span>
                                    ",
                    );
                }
                o.text(
                    "
                                </span>
                            </span>
                        ",
                );
            }
            o.text(
                "
                        ",
            );
            if !g.headers.is_empty() {
                o.text(
                    r#"
                            <span class="fs-6 text-start w-100 d-flex justify-content-between fw-lighter">
                                <span>Extra headers</span>
                                <span class="d-flex align-items-center gap-2">
                                    "#,
                );
                for header in &g.headers {
                    o.text(
                        r#"
                                        <span class="badge bg-primary label">"#,
                    );
                    o.escaped(header);
                    o.text(
                        "</span>
                                    ",
                    );
                }
                o.text(
                    "
                                </span>
                            </span>
                        ",
                );
            }
            o.text(
                r#"
                    </span>
                    <div class="collapse" id="item-"#,
            );
            o.escaped(&g.id);
            o.text(r#"">
                        <table class="table table-striped table-hover table-sm">
                            <thead>
                                <tr>
                                    <th scope="col" class="w-60">Rule</th>
                                    <th scope="col" class="w-20" class="text-center" title="How many series were produced by the rule">Series Returned</th>
                                    <th scope="col" class="w-20" class="text-center" title="How many seconds ago rule was executed">Updated</th>
                                </tr>
                            </thead>
                            <tbody>
                                "#);
            for r in &g.rules {
                o.text(
                    r#"
                                    <tr class="vm-item"#,
                );
                if !r.last_error.is_empty() {
                    o.text(" alert-danger");
                }
                o.text(
                    r#"">
                                        <td>
                                            <div class="row">
                                                <div class="col-12 mb-2">
                                                    "#,
                );
                if r.kind == TYPE_ALERTING {
                    o.text(
                        "
                                                        ",
                    );
                    if r.keep_firing_for > 0.0 {
                        o.text(
                            "
                                                            <b>alert:</b> ",
                        );
                        o.escaped(&r.name);
                        o.text(" (for: ");
                        o.shown(format_g(r.duration));
                        o.text(" seconds, keep_firing_for: ");
                        o.shown(format_g(r.keep_firing_for));
                        o.text(
                            " seconds)
                                                        ",
                        );
                    } else {
                        o.text(
                            "
                                                            <b>alert:</b> ",
                        );
                        o.escaped(&r.name);
                        o.text(" (for: ");
                        o.shown(format_g(r.duration));
                        o.text(
                            " seconds)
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
                                                        <b>record:</b> ",
                    );
                    o.escaped(&r.name);
                    o.text(
                        "
                                                    ",
                    );
                }
                o.text(
                    "
                                                    ",
                );
                if r.state == "inactive" {
                    o.text(
                        r#"
                                                        <span><a class="badge bg-success">"#,
                    );
                    o.escaped(&r.state);
                    o.text(
                        "</a></span>
                                                    ",
                    );
                } else if r.state == "pending" {
                    o.text(
                        r#"
                                                        <span><a class="badge bg-warning">"#,
                    );
                    o.escaped(&r.state);
                    o.text(
                        "</a></span>
                                                    ",
                    );
                } else if r.state == "firing" {
                    o.text(
                        r#"
                                                        <span><a class="badge bg-danger">"#,
                    );
                    o.escaped(&r.state);
                    o.text(
                        "</a></span>
                                                    ",
                    );
                } else if r.state == "ok" {
                    o.text(
                        r#"
                                                        <span><a class="badge bg-success">"#,
                    );
                    o.escaped(&r.state);
                    o.text(
                        "</a></span>
                                                    ",
                    );
                } else if r.state == "unhealthy" {
                    o.text(
                        r#"
                                                        <span><a class="badge bg-danger">"#,
                    );
                    o.escaped(&r.state);
                    o.text(
                        "</a></span>
                                                    ",
                    );
                } else if r.state == "nomatch" {
                    o.text(
                        r#"
                                                        <span><a class="badge bg-warning">"#,
                    );
                    o.escaped(&r.state);
                    o.text(
                        "</a></span>
                                                    ",
                    );
                }
                o.text(
                    "
                                                    ",
                );
                series_fetched_warn(o, prefix, r);
                o.text(
                    r#"
                                                    |
                                                    <span><a target="_blank" href=""#,
                );
                o.escaped(&format!("{prefix}{}", r.web_link()));
                o.text(
                    r#"">Details</a></span>
                                                </div>
                                                <div class="col-12">
                                                    <code><pre>"#,
                );
                o.escaped(&r.query);
                o.text(
                    r#"</pre></code>
                                                </div>
                                                <div class="col-12 mb-2">
                                                    "#,
                );
                if !r.labels.is_empty() {
                    o.text(" <b>Labels:</b>");
                }
                o.text(
                    "
                                                    ",
                );
                for (k, v) in &r.labels {
                    o.text(
                        r#"
                                                        <span class="ms-1 badge bg-primary label">"#,
                    );
                    o.escaped(k);
                    o.text("=");
                    o.escaped(v);
                    o.text(
                        "</span>
                                                    ",
                    );
                }
                o.text(
                    "
                                                </div>
                                                ",
                );
                if !r.last_error.is_empty() {
                    o.text(
                        r#"
                                                    <div class="col-12">
                                                        <b>Error:</b>
                                                        <div class="error-cell">
                                                            "#,
                    );
                    o.escaped(&r.last_error);
                    o.text(
                        "
                                                        </div>
                                                    </div>
                                                ",
                    );
                }
                o.text(
                    r#"
                                            </div>
                                        </td>
                                        <td class="text-center">"#,
                );
                o.shown(r.last_samples);
                o.text(
                    r#"</td>
                                        <td class="text-center">"#,
                );
                if r.last_evaluation.is_zero() {
                    o.text(
                        "
                                             Never
                                         ",
                    );
                } else {
                    o.text(
                        "
                                            ",
                    );
                    o.shown(format_args!("{:.3}", (Time::now() - r.last_evaluation).seconds()));
                    o.text(
                        "s ago
                                         ",
                    );
                }
                o.text(
                    "
                                        </td>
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
                <p>No groups...</p>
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

fn series_fetched_warn(o: &mut Page, prefix: &str, r: &ApiRule) {
    o.text(
        "
",
    );
    if r.is_no_match() {
        o.text(r#"
<svg
    data-bs-toggle="tooltip"
    title="No match! This rule's last evaluation hasn't selected any time series from the datasource.
    It might be that either this data is missing in the datasource or there is a typo in rule's expression.
    See more in Details."
    width="18" height="18" fill="currentColor" class="bi bi-exclamation-triangle-fill flex-shrink-0 me-2" role="img" aria-label="Warning:">
       <use href=""#);
        o.escaped(prefix);
        o.text(
            r#"static/icons/icons.svg#exclamation"/>
</svg>
"#,
        );
    }
    o.text(
        "
",
    );
}
