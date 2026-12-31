//! `text/template/template.go`: a set of named templates with their functions.
use std::collections::BTreeMap;
use std::sync::Arc;

use esm_runtime::gofmt::quote;

use crate::Result;
use crate::exec::execute;
use crate::funcs::{Func, FuncMap, builtins};
use crate::parse::{Tree, parse};
use crate::value::Value;

/// A template and the templates which it can call. Missing keys of maps give the zero value, as with
/// `Option("missingkey=zero")`. Clones share the parsed templates.
#[derive(Clone)]
pub struct Template {
    name: String,
    trees: BTreeMap<String, Arc<Tree>>,
    funcs: Arc<FuncMap>,
}

impl Template {
    pub fn new(name: impl Into<String>) -> Template {
        Template { name: name.into(), trees: BTreeMap::new(), funcs: Arc::default() }
    }

    /// Adds functions, replacing those with the same names.
    #[must_use]
    pub fn with_funcs(mut self, funcs: FuncMap) -> Template {
        Arc::make_mut(&mut self.funcs).extend(funcs);
        self
    }

    /// Parses `text` as the body of the template. It may define other templates. Nothing changes on errors.
    pub fn parse(&mut self, text: &str) -> Result<()> {
        let name = self.name.clone();
        self.parse_as(&name, text)
    }

    /// Parses `text` as the template called `name`, as `t.New(name).Parse(text)`.
    pub fn parse_as(&mut self, name: &str, text: &str) -> Result<()> {
        let trees = parse(name, text, &|f| self.funcs.contains_key(f) || builtins().contains_key(f))?;
        for (name, tree) in trees {
            // An empty template doesn't replace another one.
            if !tree.root.is_empty() || !self.trees.contains_key(&name) {
                self.trees.insert(name, Arc::new(tree));
            }
        }
        Ok(())
    }

    /// The names of the templates with their parse trees as text.
    pub fn templates(&self) -> Vec<(&str, String)> {
        self.trees.iter().map(|(name, tree)| (name.as_str(), tree.root.to_string())).collect()
    }

    pub fn execute(&self, data: Value) -> Result<String> {
        if !self.trees.contains_key(&self.name) {
            return Err(format!("template: {}: {} is an incomplete or empty template", self.name, quote(&self.name)));
        }
        execute(self, &self.name, data)
    }

    pub(crate) fn tree(&self, name: &str) -> Option<(&str, &Tree)> {
        self.trees.get_key_value(name).map(|(name, tree)| (name.as_str(), &**tree))
    }

    /// The function `name`, and whether it is a predefined one.
    pub(crate) fn func(&self, name: &str) -> Option<(&Func, bool)> {
        let own = self.funcs.get(name).map(|f| (f, false));
        own.or_else(|| builtins().get(name).map(|f| (f, true)))
    }
}

impl std::fmt::Debug for Template {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Template").field("name", &self.name).field("templates", &self.templates()).finish()
    }
}
