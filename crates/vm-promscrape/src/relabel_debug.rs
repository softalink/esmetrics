//! `/target-relabel-debug` and `/metric-relabel-debug`.
use std::io::Write;

use vm_http::httpserver::{Request, ResponseWriter, enable_cors};
use vm_protocol::promrelabel;

use crate::targetstatus::{get_metric_relabel_context_by_target_id, get_target_relabel_context_by_target_id};

fn set_json_headers(w: &mut ResponseWriter, r: &Request) {
    enable_cors(w, r);
    w.set_header("Content-Type", "application/json");
}

/// The text of the rule editor: the scrape rules followed by the remote write ones.
fn compose_relabel_configs(scrape: &str, rw_global: &str, rw_url: &str, rw_url_idx: usize) -> String {
    let mut out = String::new();
    if !scrape.is_empty() {
        out = format!("# -promscrape.config .scrape_configs[].metric_relabel_configs\n{}\n", scrape.trim());
    }
    if !rw_global.is_empty() {
        out.push_str(&format!("\n# -remoteWrite.relabelConfig\n{}\n", rw_global.trim()));
    }
    if !rw_url.is_empty() {
        out.push_str(&format!(
            "\n# -remoteWrite.urlRelabelConfig=remote-write-url-{rw_url_idx}\n{}\n",
            rw_url.trim()
        ));
    }
    out
}

/// Serves `/metric-relabel-debug`. The remote write rules are empty on a single node.
///
/// Only the `format=json` response exists so far; see `vm_protocol::promrelabel`.
pub fn write_metric_relabel_debug(
    w: &mut ResponseWriter,
    r: &mut Request,
    rw_global_relabel_configs: &str,
    rw_url_relabel_configs: &[String],
) -> std::io::Result<()> {
    let mut value = |key: &str| r.form_value(key).to_owned();
    let mut target_id = value("id");
    let mut metric = value("metric");
    let mut relabel_configs = value("relabel_configs");
    // Set when another URL is picked in the dropdown, which reloads everything.
    let reload = !value("reload_url_relabel_configs").is_empty();
    let rw_url_idx = value("url_relabel_configs_index");
    let format = value("format");
    let mut err = None;

    if (metric.is_empty() && relabel_configs.is_empty()) || reload {
        let mut scrape_rules = String::new();
        if !target_id.is_empty() {
            match get_metric_relabel_context_by_target_id(&target_id) {
                Some((pcs, labels)) => {
                    scrape_rules = pcs.to_string();
                    metric = format!("up{labels}");
                }
                None => {
                    err = Some(format!("cannot find target for id={target_id}"));
                    target_id.clear();
                }
            }
        }
        // An invalid index falls back to the first URL.
        let idx = rw_url_idx.parse::<usize>().ok().filter(|&i| i < rw_url_relabel_configs.len()).unwrap_or(0);
        let rw_url = rw_url_relabel_configs.get(idx).map_or("", String::as_str);
        relabel_configs = compose_relabel_configs(&scrape_rules, rw_global_relabel_configs, rw_url, idx);
    }

    if format == "json" {
        set_json_headers(w, r);
    }
    let mut out = String::new();
    promrelabel::write_metric_relabel_debug(&mut out, &metric, &relabel_configs, err.as_deref());
    w.write_all(out.as_bytes())
}

/// Serves `/target-relabel-debug`. Only the `format=json` response exists so far.
pub fn write_target_relabel_debug(w: &mut ResponseWriter, r: &mut Request) -> std::io::Result<()> {
    let mut value = |key: &str| r.form_value(key).to_owned();
    let target_id = value("id");
    let mut metric = value("metric");
    let mut relabel_configs = value("relabel_configs");
    let format = value("format");
    let mut err = None;

    if metric.is_empty() && relabel_configs.is_empty() && !target_id.is_empty() {
        match get_target_relabel_context_by_target_id(&target_id) {
            Some((pcs, labels)) => {
                metric = labels.labels_string();
                relabel_configs = format!("# -promscrape.config .scrape_configs[].relabel_configs\n{pcs}");
            }
            None => err = Some(format!("cannot find target for id={target_id}")),
        }
    }
    if format == "json" {
        set_json_headers(w, r);
    }
    let mut out = String::new();
    promrelabel::write_target_relabel_debug(&mut out, &metric, &relabel_configs, err.as_deref());
    w.write_all(out.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composes_rules() {
        assert_eq!(compose_relabel_configs("", "", "", 0), "");
        assert_eq!(
            compose_relabel_configs("- a\n", "- b", "- c ", 1),
            "# -promscrape.config .scrape_configs[].metric_relabel_configs\n- a\n\n# -remoteWrite.relabelConfig\n- b\n\n# -remoteWrite.urlRelabelConfig=remote-write-url-1\n- c\n"
        );
    }
}
