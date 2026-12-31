//! The pages of an alert and of a rule.
use esm_gotemplate::time::RFC3339;
use esm_runtime::gofmt::format_g;

use super::{Page, PageContext, footer, header};
use crate::rule::{ApiAlert, ApiRule, TYPE_ALERTING};

pub fn alert(p: &PageContext, alert: &ApiAlert) -> String {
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
    header(o, p, "");
    o.text(
        "
    ",
    );
    o.text(
        r#"
    <div class="display-6 pb-3 mb-3">Alert: "#,
    );
    o.escaped(&alert.name);
    o.text(r#"<span class="ms-2 badge "#);
    if alert.state == "firing" {
        o.text("bg-danger");
    } else {
        o.text(" bg-warning text-dark");
    }
    o.text(r#"">"#);
    o.escaped(&alert.state);
    o.text(
        r#"</span></div>
    <div class="container border-bottom p-2">
      <div class="row">
        <div class="col-2">
          Active at
        </div>
        <div class="col">
          "#,
    );
    o.escaped(&alert.active_at.format(RFC3339));
    o.text(
        r#"
        </div>
      </div>
      </div>
    <div class="container border-bottom p-2">
      <div class="row">
        <div class="col-2">
          Expr
        </div>
        <div class="col">
          <code><pre>"#,
    );
    o.escaped(&alert.expression);
    o.text(
        r#"</pre></code>
        </div>
      </div>
    </div>
    <div class="container border-bottom p-2">
      <div class="row">
        <div class="col-2">
          Labels
        </div>
        <div class="col">
           "#,
    );
    for (k, v) in &alert.labels {
        o.text(
            r#"
                <span class="m-1 badge bg-primary">"#,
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
        r#"
        </div>
      </div>
    </div>
    <div class="container border-bottom p-2">
      <div class="row">
        <div class="col-2">
          Annotations
        </div>
        <div class="col">
           "#,
    );
    for (k, v) in &alert.annotations {
        o.text(
            "
                <b>",
        );
        o.escaped(k);
        o.text(
            r#":</b><br>
                <p class="annotations">"#,
        );
        o.escaped(v);
        o.text(
            "</p>
          ",
        );
    }
    o.text(
        r#"
        </div>
      </div>
    </div>
    <div class="container border-bottom p-2">
      <div class="row">
        <div class="col-2">
          Group
        </div>
        <div class="col">
           <a target="_blank" href=""#,
    );
    o.escaped(prefix);
    o.text("groups#group-");
    o.escaped(&alert.group_id);
    o.text(r#"">"#);
    o.escaped(&alert.group_id);
    o.text(
        r#"</a>
        </div>
      </div>
    </div>
     <div class="container border-bottom p-2">
      <div class="row">
        <div class="col-2">
          Source link
        </div>
        <div class="col">
           <a target="_blank" href=""#,
    );
    o.escaped(&alert.source_link);
    o.text(
        r#"">Link</a>
        </div>
      </div>
    </div>
    "#,
    );
    footer(o);
    o.text(
        "

",
    );
    page.0
}

pub fn rule(p: &PageContext, rule: &ApiRule) -> String {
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
    header(o, p, "");
    o.text(
        "
    ",
    );
    let series_fetched_enabled = rule.updates.iter().any(|u| u.series_fetched.is_some());
    let series_fetched_warning = rule.updates.iter().any(|u| u.series_fetched == Some(0) && u.samples == 0);
    o.text(
        r#"
    <div class="display-6 pb-3 mb-3">Rule: "#,
    );
    o.escaped(&rule.name);
    o.text(r#"<span class="ms-2 badge "#);
    if rule.health != "ok" {
        o.text("bg-danger");
    } else {
        o.text(" bg-success text-dark");
    }
    o.text(r#"">"#);
    o.escaped(rule.health);
    o.text(
        r#"</span></div>
    <div class="container border-bottom p-2">
      <div class="row">
        <div class="col-2">
          Expr
        </div>
        <div class="col">
          <code><pre>"#,
    );
    o.escaped(&rule.query);
    o.text(
        "</pre></code>
        </div>
      </div>
    </div>
    ",
    );
    if rule.kind == TYPE_ALERTING {
        o.text(
            r#"
    <div class="container border-bottom p-2">
      <div class="row">
        <div class="col-2">
          For
        </div>
        <div class="col">
         "#,
        );
        o.shown(format_g(rule.duration));
        o.text(
            " seconds
        </div>
      </div>
    </div>
    ",
        );
        if rule.keep_firing_for > 0.0 {
            o.text(
                r#"
    <div class="container border-bottom p-2">
      <div class="row">
        <div class="col-2">
          Keep firing for
        </div>
        <div class="col">
         "#,
            );
            o.shown(format_g(rule.keep_firing_for));
            o.text(
                " seconds
        </div>
      </div>
    </div>
    ",
            );
        }
        o.text(
            "
    ",
        );
    }
    o.text(
        r#"
    <div class="container border-bottom p-2">
      <div class="row">
        <div class="col-2">
          Labels
        </div>
        <div class="col">
          "#,
    );
    for (k, v) in &rule.labels {
        o.text(
            r#"
                <span class="m-1 badge bg-primary">"#,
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
      </div>
    </div>
    ",
    );
    if rule.kind == TYPE_ALERTING {
        o.text(
            r#"
    <div class="container border-bottom p-2">
      <div class="row">
        <div class="col-2">
          Annotations
        </div>
        <div class="col">
          "#,
        );
        for (k, v) in &rule.annotations {
            o.text(
                "
                <b>",
            );
            o.escaped(k);
            o.text(
                r#":</b><br>
                <p class="annotations">"#,
            );
            o.escaped(v);
            o.text(
                "</p>
          ",
            );
        }
        o.text(
            r#"
        </div>
      </div>
    </div>
    <div class="container border-bottom p-2">
      <div class="row">
        <div class="col-2">
          Debug
        </div>
        <div class="col">
           "#,
        );
        o.shown(rule.debug);
        o.text(
            "
        </div>
      </div>
    </div>
    ",
        );
    }
    o.text(
        r#"
    <div class="container border-bottom p-2">
      <div class="row">
        <div class="col-2">
          Group
        </div>
        <div class="col">
           <a target="_blank" href=""#,
    );
    o.escaped(prefix);
    o.text("groups#group-");
    o.escaped(&rule.group_id);
    o.text(r#"">"#);
    o.escaped(&rule.group_id);
    o.text(
        "</a>
        </div>
      </div>
    </div>

    <br>
    ",
    );
    if series_fetched_warning {
        o.text(r#"
    <div class="alert alert-warning" role="alert">
       <strong>Warning:</strong> some of updates have "Series fetched" equal to 0.<br>
       It might be that either this data is missing in the datasource or there is a typo in rule's expression.
       For example, <strong>foo{label="bar"} > 0</strong> could never trigger because <strong>foo{label="bar"}</strong>
       metric doesn't exist.
       <br>
       Rule's expressions without time series selector, like <strong>expr: 42</strong> or <strong>expr: time()</strong>
       aren't fetching time series from datasource, so they could have "Series fetched" equal to 0 and this won't be a problem.
       <br>
       See more details about this detection <a target="_blank" href="https://github.com/VictoriaMetrics/VictoriaMetrics/issues/4039">here</a>.
    </div>
    "#);
    }
    o.text(
        r#"
    <div class="display-6 pb-3">Last "#,
    );
    o.shown(rule.updates.len());
    o.text("/");
    o.shown(rule.max_updates);
    o.text(r#" updates</span>:</div>
        <table class="table table-striped table-hover table-sm">
            <thead>
                <tr>
                    <th scope="col" title="The time when the rule was executed">Updated at</th>
                    <th scope="col" class="w-10 text-center" title="How many series expression returns. Each series will represent an alert.">Series returned</th>
                    "#);
    if series_fetched_enabled {
        o.text(r#"<th scope="col" class="w-10 text-center" title="How many series were scanned by datasource during the evaluation">Series fetched</th>"#);
    }
    o.text(r#"
                    <th scope="col" class="w-10 text-center" title="How many seconds request took">Duration</th>
                    <th scope="col" class="text-center" title="The time used in execution query request">Execution timestamp</th>
                    <th scope="col" class="text-center" title="cURL command with request example">cURL</th>
                </tr>
            </thead>
            <tbody>

     "#);
    for u in &rule.updates {
        o.text(
            "
             <tr",
        );
        if u.err.is_some() {
            o.text(r#" class="alert-danger""#);
        }
        o.text(
            r#">
                 <td>
                    <span class="badge bg-primary rounded-pill me-3" title="Updated at">"#,
        );
        o.escaped(&u.time.format(RFC3339));
        o.text(
            r#"</span>
                 </td>
                 <td class="text-center">"#,
        );
        o.shown(u.samples);
        o.text(
            "</td>
                 ",
        );
        if series_fetched_enabled {
            o.text(r#"<td class="text-center">"#);
            if let Some(series_fetched) = u.series_fetched {
                o.shown(series_fetched);
            }
            o.text("</td>");
        }
        o.text(
            r#"
                 <td class="text-center">"#,
        );
        o.shown(format_args!("{:.3}", u.duration.seconds()));
        o.text(
            r#"s</td>
                 <td class="text-center">"#,
        );
        o.escaped(&u.at.format(RFC3339));
        o.text(
            r#"</td>
                 <td>
                    <textarea class="curl-area" rows="1" onclick="this.focus();this.select()">"#,
        );
        o.escaped(&u.curl);
        o.text(
            "</textarea>
                </td>
             </tr>
          </li>
          ",
        );
        if let Some(err) = &u.err {
            o.text(
                "
             <tr",
            );
            if u.err.is_some() {
                o.text(r#" class="alert-danger""#);
            }
            o.text(
                r#">
               <td colspan=""#,
            );
            if series_fetched_enabled {
                o.text("6");
            } else {
                o.text("5");
            }
            o.text(
                r#"">
                   <span class="alert-danger">"#,
            );
            o.escaped(err);
            o.text(
                "</span>
               </td>
             </tr>
          ",
            );
        }
        o.text(
            "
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
