//! Port of `functions_api.go`.
//!
//! See <https://graphite.readthedocs.io/en/latest/functions.html#function-api>

use std::collections::BTreeMap;
use std::io::Write;

use anyhow::{Result, anyhow};
use esm_http::httpserver::{Request, ResponseWriter};
use esm_http::httputil::get_bool;
use esm_runtime::gofmt;

use super::metrics_api::{jsonp_arg, set_json_headers};

/// `functions.json` as Go marshals it; written by `testdata/gen_functions.go.txt`.
/// The descriptions are those of graphite-web, Copyright 2008 Orbitz WorldWide, Apache License 2.0.
const FUNCTIONS: &str = include_str!("functions.tsv");

struct FuncInfo {
    name: &'static str,
    group: &'static str,
    /// The group and the function as JSON.
    group_json: &'static str,
    json: &'static str,
}

fn functions() -> impl Iterator<Item = FuncInfo> {
    FUNCTIONS.lines().filter(|l| !l.starts_with('#')).filter_map(|l| {
        let mut f = l.splitn(4, '\t');
        Some(FuncInfo { name: f.next()?, group: f.next()?, group_json: f.next()?, json: f.next()? })
    })
}

/// A JSON object of the entries, whose keys are already JSON strings.
fn object<'a>(entries: impl Iterator<Item = (String, &'a str)>) -> String {
    let entries: Vec<String> = entries.map(|(k, v)| format!("{k}:{v}")).collect();
    format!("{{{}}}", entries.join(","))
}

/// The response of `/functions`.
fn list_functions(group: &str, grouped: bool) -> String {
    let selected = functions().filter(|f| group.is_empty() || f.group == group);
    let key = |name: &str| format!("\"{name}\"");
    if !grouped {
        return object(selected.map(|f| (key(f.name), f.json)));
    }
    let mut groups: BTreeMap<&str, (&str, Vec<FuncInfo>)> = BTreeMap::new();
    for f in selected {
        groups.entry(f.group).or_insert_with(|| (f.group_json, Vec::new())).1.push(f);
    }
    let groups: Vec<(&str, String)> = groups
        .into_values()
        .map(|(group_json, fs)| (group_json, object(fs.into_iter().map(|f| (key(f.name), f.json)))))
        .collect();
    object(groups.iter().map(|(k, v)| ((*k).to_owned(), v.as_str())))
}

fn write_json(data: &str, jsonp: &str, w: &mut ResponseWriter) -> Result<()> {
    set_json_headers(w, jsonp);
    if jsonp.is_empty() {
        w.write_all(data.as_bytes())?;
    } else {
        write!(w, "{jsonp}({data})")?;
    }
    Ok(())
}

/// Handles `/functions`.
pub fn functions_handler(w: &mut ResponseWriter, r: &mut Request) -> Result<()> {
    let jsonp = jsonp_arg(r)?;
    let grouped = get_bool(r, "grouped");
    let data = list_functions(r.form_value("group"), grouped);
    write_json(&data, &jsonp, w)
}

/// Handles `/functions/<func_name>`.
pub fn function_details_handler(func_name: &str, w: &mut ResponseWriter, r: &mut Request) -> Result<()> {
    let jsonp = jsonp_arg(r)?;
    let f = functions()
        .find(|f| f.name == func_name)
        .ok_or_else(|| anyhow!("cannot find function {}", gofmt::quote(func_name)))?;
    write_json(f.json, &jsonp, w)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fnv1a(data: &[u8]) -> u64 {
        data.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
    }

    #[test]
    fn responses_are_the_ones_of_go() {
        let hashes: Vec<u64> = FUNCTIONS.lines().filter_map(|l| l.strip_prefix('#')?.parse().ok()).collect();
        assert_eq!(hashes, [fnv1a(list_functions("", false).as_bytes()), fnv1a(list_functions("", true).as_bytes())]);
        assert_eq!(list_functions("no such group", true), "{}");
    }

    #[test]
    fn details_and_jsonp() {
        let mut r = Request::new("GET", "/functions/absolute?jsonp=cb").unwrap();
        let mut w = ResponseWriter::recorder();
        function_details_handler("absolute", &mut w, &mut r).unwrap();
        let body = std::str::from_utf8(w.body()).unwrap();
        assert!(body.starts_with("cb({\"name\":\"absolute\",") && body.ends_with("})"), "{body}");
        let err = function_details_handler("nope", &mut ResponseWriter::recorder(), &mut r).unwrap_err();
        assert_eq!(err.to_string(), "cannot find function \"nope\"");
    }
}
