//! YAML merge keys (`<<`), which [`yaml::parse`] leaves as ordinary entries.
use std::collections::HashSet;

use anyhow::{Result, bail};
use esm_http::promauth::yaml;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

/// The only map-typed field of the configs; all the other mappings fill structs.
const MAP_FIELD: &str = "labels";

/// Returns `node` with the merge keys resolved as yaml.v2 does it.
pub(super) fn expand_merges(node: &Yaml) -> Result<Yaml> {
    expand(node, false)
}

fn expand(node: &Yaml, is_map: bool) -> Result<Yaml> {
    Ok(match node {
        Yaml::Array(items) => Yaml::Array(items.iter().map(expand_merges).collect::<Result<_>>()?),
        Yaml::Hash(src) => {
            let mut dst = Hash::new();
            merge(&mut dst, src, is_map)?;
            Yaml::Hash(dst)
        }
        _ => node.clone(),
    })
}

/// Applies the entries of `src` in document order: a later entry overrides an earlier one of a
/// struct, whether either of them is merged or not. A map rejects that in strict mode.
fn merge(dst: &mut Hash, src: &Hash, is_map: bool) -> Result<()> {
    let mut own = HashSet::new();
    for (key, value) in src {
        // Plain scalars are `Real`, so a quoted "<<" is an ordinary key.
        if matches!(key, Yaml::Real(s) if s == "<<") {
            merge_value(dst, value, is_map)?;
            continue;
        }
        let name = yaml::string(key, "key")?;
        let value = expand(value, name == MAP_FIELD)?;
        let is_repeated = !own.insert(name.clone());
        let overrides = dst.insert(Yaml::String(name.clone()), value).is_some();
        if is_repeated || (is_map && overrides) {
            bail!("yaml: unmarshal errors: key {} already set in map", esm_runtime::gofmt::Quoted(&name));
        }
    }
    Ok(())
}

fn merge_value(dst: &mut Hash, value: &Yaml, is_map: bool) -> Result<()> {
    const WANT_MAP: &str = "yaml: map merge requires map or sequence of maps as the value";
    match value {
        Yaml::Hash(src) => merge(dst, src, is_map)?,
        // Backwards, as earlier maps take precedence.
        Yaml::Array(items) => {
            for item in items.iter().rev() {
                let Yaml::Hash(src) = item else { bail!(WANT_MAP) };
                merge(dst, src, is_map)?;
            }
        }
        _ => bail!(WANT_MAP),
    }
    Ok(())
}
