//! The `filters` of the Docker mechanisms.
use anyhow::{Context as _, Result};
use esm_http::promauth::yaml;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::common::opt_string;
use crate::yamlconv::{put, text};

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Filter {
    pub name: String,
    pub values: Vec<String>,
}

pub(crate) fn parse_filters(v: &Yaml) -> Result<Vec<Filter>> {
    if v.is_null() {
        return Ok(Vec::new());
    }
    let filter = |v: &Yaml| {
        let mut f = Filter::default();
        yaml::fill(v, "docker.Filter", |key, v| {
            match key {
                "name" => f.name = opt_string(v, key)?.unwrap_or_default(),
                "values" => f.values = yaml::string_list(v, key)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(f)
    };
    v.as_vec().context("filters must be a list")?.iter().map(filter).collect()
}

pub(crate) fn put_filters(h: &mut Hash, filters: &[Filter]) {
    if filters.is_empty() {
        return;
    }
    let filter = |f: &Filter| {
        let mut m = Hash::new();
        put(&mut m, "name", text(f.name.as_str()));
        put(&mut m, "values", Yaml::Array(f.values.iter().map(|v| text(v.as_str())).collect()));
        Yaml::Hash(m)
    };
    put(h, "filters", Yaml::Array(filters.iter().map(filter).collect()));
}
