use std::collections::BTreeMap;

use crate::promutil::Labels;

/// Returns the scrape URL of a target and its address with a port.
pub fn get_scrape_url(labels: &Labels, extra_params: &BTreeMap<String, Vec<String>>) -> (String, String) {
    let get = |name: &str| String::from_utf8_lossy(labels.get(name)).into_owned();
    let or = |v: String, default: &str| if v.is_empty() { default.to_owned() } else { v };
    let mut scheme = or(get("__scheme__"), "http");
    let mut metrics_path = or(get("__metrics_path__"), "/metrics");
    let mut address = get("__address__");
    if address.is_empty() {
        return (String::new(), String::new());
    }
    for s in ["http", "https"] {
        if let Some(rest) = address.strip_prefix(&format!("{s}://")) {
            scheme = s.to_owned();
            address = rest.to_owned();
        }
    }
    if let Some(n) = address.find('/') {
        metrics_path = address.split_off(n);
    }
    let address_with_port = match address.contains(':') {
        true => address.clone(),
        false => format!("{address}:{}", if scheme == "https" { 443 } else { 80 }),
    };
    if !metrics_path.starts_with('/') {
        metrics_path.insert(0, '/');
    }
    let params = params_from_labels(labels, extra_params);
    let question = match () {
        () if params.is_empty() => "",
        () if metrics_path.contains('?') => "&",
        () => "?",
    };
    let encoded: Vec<String> = params
        .iter()
        .flat_map(|(k, vs)| vs.iter().map(move |v| format!("{}={}", query_escape(k), query_escape(v))))
        .collect();
    (format!("{scheme}://{address}{metrics_path}{question}{}", encoded.join("&")), address_with_port)
}

fn params_from_labels(labels: &Labels, extra_params: &BTreeMap<String, Vec<String>>) -> BTreeMap<String, Vec<String>> {
    labels
        .labels
        .iter()
        .filter_map(|l| {
            let name = String::from_utf8_lossy(l.name.strip_prefix(b"__param_")?).into_owned();
            let mut values = vec![String::from_utf8_lossy(&l.value).into_owned()];
            values.extend(extra_params.get(&name).into_iter().flat_map(|p| p.iter().skip(1).cloned()));
            Some((name, values))
        })
        .collect()
}

/// Go's `url.QueryEscape`.
fn query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(char::from(b)),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests;
