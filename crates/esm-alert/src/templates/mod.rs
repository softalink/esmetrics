//! `app/vmalert/templates`: the templates of annotations and labels, with the functions they can use.

// Translated from app/vmalert/templates/template.go of VictoriaMetrics to Rust and modified. The original has this notice:
//
// Copyright 2013 The Prometheus Authors
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

mod funcs;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use esm_gotemplate::{ArgType, Func, FuncMap, StructValue, Template, Value};
use esm_http::url::Url;
use esm_runtime::gofmt::{Quoted, quote};
use parking_lot::RwLock;

use crate::datasource::Metric;
use crate::doublestar::filepath_glob;

/// The execution of a template with an empty tree fails.
const DEFAULT_TEMPLATE: &str = r#"{{- define "default.template" -}}{{- end -}}"#;

/// The type of a metric for the function `query` and those which take its results.
const METRIC: ArgType = ArgType::Named("templates.metric");
const METRICS: ArgType = ArgType::Named("[]templates.metric");

#[derive(Clone, Default)]
struct TextTemplate {
    current: Option<Template>,
    replacement: Option<Template>,
}

static MASTER_TEMPLATE: RwLock<TextTemplate> = RwLock::new(TextTemplate { current: None, replacement: None });

fn new_template() -> Result<Template> {
    let mut template = Template::new("").with_funcs(funcs::template_funcs());
    template.parse(DEFAULT_TEMPLATE).map_err(|e| anyhow!(e))?;
    Ok(template)
}

fn parse_files(template: &mut Template, paths: &[String]) -> Result<()> {
    for path in paths {
        let text = std::fs::read(path).with_context(|| format!("open {path}"))?;
        let name = path.rsplit('/').next().unwrap_or(path);
        template.parse_as(name, &String::from_utf8_lossy(&text)).map_err(|e| anyhow!(e))?;
    }
    Ok(())
}

/// Loads the templates matching the globs. The first ones are used at once, later ones after a [`reload`].
pub fn load(path_patterns: &[String], external_url: &Url) -> Result<()> {
    let mut template = new_template()?;
    for pattern in path_patterns {
        let paths = filepath_glob(pattern)
            .with_context(|| format!("failed to retrieve a template glob {}", Quoted(pattern)))?;
        parse_files(&mut template, &paths)
            .with_context(|| format!("failed to parse template glob {}", Quoted(pattern)))?;
    }
    template.execute(Value::Nil).map_err(|e| anyhow!("failed to execute template: {e}"))?;
    let template = template.with_funcs(funcs_with_external_url(external_url));
    let mut master = MASTER_TEMPLATE.write();
    if master.current.is_none() {
        master.current = Some(template);
    } else {
        master.replacement = Some(template);
    }
    Ok(())
}

/// Replaces the current templates by those of the last [`load`].
pub fn reload() {
    let mut master = MASTER_TEMPLATE.write();
    if let Some(replacement) = master.replacement.take() {
        master.current = Some(replacement);
    }
}

/// `query` for templates.
pub type QueryFn = Arc<dyn Fn(&str) -> Result<Vec<Metric>> + Send + Sync>;

/// A copy of the current templates with more functions.
pub fn get_with_funcs(funcs: FuncMap) -> Result<Template> {
    let current = MASTER_TEMPLATE.read().current.clone();
    Ok(current.map_or_else(new_template, Ok)?.with_funcs(funcs))
}

fn metric_value(labels: Vec<(String, String)>, timestamp: i64, value: f64) -> Value {
    Value::Struct(Arc::new(StructValue {
        type_name: "templates.metric",
        fields: vec![
            ("Labels", Value::StrMap(Arc::new(labels.into_iter().collect()))),
            ("Timestamp", Value::Int64(timestamp)),
            ("Value", Value::Float(value)),
        ],
        embeds_first: false,
    }))
}

fn metrics_value(metrics: Vec<Value>) -> Value {
    Value::List { elem: "templates.metric", items: metrics.into() }
}

fn metrics_to_value(metrics: Vec<Metric>) -> Value {
    let to_value = |m: Metric| {
        let labels = m.labels.into_iter().map(|l| (l.name, l.value)).collect();
        metric_value(labels, m.timestamps.first().copied().unwrap_or(0), m.values.first().copied().unwrap_or(0.0))
    };
    metrics_value(metrics.into_iter().map(to_value).collect())
}

/// The functions which depend on the datasource.
pub fn funcs_with_query(query: Option<QueryFn>) -> FuncMap {
    let query = Func::new(&[ArgType::String], move |args| {
        let q = args[0].as_str().unwrap_or_default();
        let Some(query) = &query else {
            return Err(format!("cannot execute query {}: query is not available in this context", quote(q)));
        };
        query(q).map(metrics_to_value).map_err(|e| format!("{e:#}"))
    });
    HashMap::from([("query", query)])
}

fn funcs_with_external_url(external_url: &Url) -> FuncMap {
    let constant = |s: String| Func::new(&[], move |_| Ok(s.as_str().into()));
    HashMap::from([
        ("externalURL", constant(external_url.to_string())),
        ("pathPrefix", constant(external_url.path.clone())),
    ])
}
