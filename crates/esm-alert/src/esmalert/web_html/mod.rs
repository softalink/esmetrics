//! The pages of the web UI, which a script generated from `web.qtpl` and `tpl/*.qtpl`.
mod details;
mod groups;
mod lists;

use esm_runtime::buildinfo;

use super::web::{API_LINKS, NAV_ITEMS, SYSTEM_LINKS};
use crate::esmalertutil::{html_escape, join_path};

pub use details::{alert, rule};
pub use groups::list_groups;
pub use lists::{list_alerts, list_targets};

/// What all the pages show.
pub struct PageContext<'a> {
    /// The start of links.
    pub prefix: String,
    /// The error of the last reload.
    pub config_error: Option<&'a str>,
}

#[derive(Default)]
struct Page(String);

impl Page {
    fn text(&mut self, s: &str) {
        self.0.push_str(s);
    }

    fn escaped(&mut self, s: &str) {
        self.0.push_str(&html_escape(s));
    }

    fn shown(&mut self, v: impl std::fmt::Display) {
        self.0.push_str(&v.to_string());
    }
}

pub fn welcome(p: &PageContext, is_proxied: bool) -> String {
    let mut page = Page::default();
    let o = &mut page;
    o.text(
        "
    ",
    );
    header(o, p, "esmalert");
    o.text(
        "
    <p>
        Version ",
    );
    o.escaped(buildinfo::version());
    o.text(
        " <br>

        API:<br>
        ",
    );
    for (p, doc) in API_LINKS {
        o.text(
            "
            ",
        );
        o.text(
            r#"
            <a href=""#,
        );
        o.escaped(p);
        o.text(r#"">"#);
        o.escaped(p);
        o.text("</a> - ");
        o.escaped(doc);
        o.text(
            "<br/>
        ",
        );
    }
    o.text(
        "
        ",
    );
    if !is_proxied {
        o.text(
            "
            System:<br>
            ",
        );
        for (p, doc) in SYSTEM_LINKS {
            o.text(
                "
                ",
            );
            o.text(
                r#"
                <a href=""#,
            );
            o.escaped(p);
            o.text(r#"">"#);
            o.escaped(p);
            o.text("</a> - ");
            o.escaped(doc);
            o.text(
                "<br/>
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
    </p>
    ",
    );
    footer(o);
    o.text(
        "
",
    );
    page.0
}

fn header(o: &mut Page, p: &PageContext, title: &str) {
    let prefix = p.prefix.as_str();
    o.text(
        "
",
    );
    o.text(
        r#"
<!DOCTYPE html>
<html lang="en">
<head>
    <title>esmalert"#,
    );
    if !title.is_empty() {
        o.text(" - ");
        o.escaped(title);
    }
    o.text(
        r#"</title>
    <link href=""#,
    );
    o.escaped(prefix);
    o.text(
        r#"static/css/bootstrap.min.css" rel="stylesheet" />
    <link href=""#,
    );
    o.escaped(prefix);
    o.text(
        r#"static/css/custom.css" rel="stylesheet" />
    <script src=""#,
    );
    o.escaped(prefix);
    o.text(
        r#"static/js/bootstrap.bundle.min.js" type="text/javascript" defer></script>
    <script src=""#,
    );
    o.escaped(prefix);
    o.text(
        r#"static/js/custom.js" type="text/javascript" defer></script>
</head>
<body>
    "#,
    );
    print_nav_items(o, p, title);
    o.text(
        r#"
    <main class="px-4 py-2">
    "#,
    );
    error_body(o, p.config_error);
    o.text(
        "
",
    );
}

fn print_nav_items(o: &mut Page, p: &PageContext, current: &str) {
    let prefix = p.prefix.as_str();
    o.text(
        "
",
    );
    o.text(
        r#"
<nav class="navbar navbar-expand navbar-dark fixed-top bg-dark">
  <div class="container-fluid">
    <div class="collapse navbar-collapse" id="navbarCollapse">
        <ul class="navbar-nav me-auto mb-0 align-items-center">
            "#,
    );
    for item in NAV_ITEMS {
        o.text(
            r#"
                <li class="nav-item">
                    "#,
        );
        o.text(
            r#"
                    <a class="d-flex gap-2 align-items-center nav-link"#,
        );
        if current == item.name {
            o.text(" active");
        }
        o.text(
            r#""
                       href=""#,
        );
        if item.url.contains("://") {
            o.escaped(item.url);
        } else {
            o.escaped(&join_path(&[prefix, item.url]));
        }
        o.text(
            r#"">
                        "#,
        );
        if !item.icon.is_empty() {
            o.text(
                r#"
                        <svg width="40" height="40"><use href=""#,
            );
            o.escaped(prefix);
            o.text("static/icons/icons.svg#");
            o.escaped(item.icon);
            o.text(
                r#""></svg>
                        "#,
            );
        }
        o.text(
            "
                        ",
        );
        o.escaped(item.name);
        o.text(
            "
                    </a>
                </li>
            ",
        );
    }
    o.text(
        "
        </ul>
  </div>
  ",
    );
    error_icon(o, p.config_error);
    o.text(
        "
</nav>
",
    );
}

fn error_icon(o: &mut Page, err: Option<&str>) {
    o.text(
        "
",
    );
    if err.is_some() {
        o.text(r##"
<div class="d-flex" data-bs-toggle="tooltip" data-bs-placement="left" title="Configuration file failed to reload! Click to see more details.">
  <a type="button" data-bs-toggle="collapse" href="#reload-groups-error">
      <span class="text-danger">
          <svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" fill="currentColor" class="bi bi-exclamation-triangle-fill" viewBox="0 0 16 16">
              <path d="M8.982 1.566a1.13 1.13 0 0 0-1.96 0L.165 13.233c-.457.778.091 1.767.98 1.767h13.713c.889 0 1.438-.99.98-1.767L8.982 1.566zM8 5c.535 0 .954.462.9.995l-.35 3.507a.552.552 0 0 1-1.1 0L7.1 5.995A.905.905 0 0 1 8 5zm.002 6a1 1 0 1 1 0 2 1 1 0 0 1 0-2z"/>
          </svg>
      </span>
  </a>
</div>
"##);
    }
    o.text(
        "
",
    );
}

fn error_body(o: &mut Page, err: Option<&str>) {
    o.text(
        "
",
    );
    if let Some(err) = err {
        o.text(
            r#"
<div class="collapse mt-2 mb-2" id="reload-groups-error">
  <div class="card card-body">
    "#,
        );
        o.escaped(err);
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
}

fn footer(o: &mut Page) {
    o.text(
        "
        </main>
    </body>
</html>
",
    );
}
