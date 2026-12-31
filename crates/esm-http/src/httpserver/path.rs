//! `/{prefix}/{tenantID}/{suffix}` paths.
use anyhow::{Result, anyhow, bail};
use esm_runtime::gofmt::Quoted;

use crate::headers::Headers;

#[derive(Debug, PartialEq)]
pub struct Path {
    pub prefix: String,
    pub auth_token: String,
    pub suffix: String,
}

const URL_FORMAT: &str = "see https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#url-format";

/// Double slashes may appear due to improper copy-pasting of the url.
fn split_segment(s: &str) -> Option<(&str, &str)> {
    let (head, tail) = s.trim_start_matches('/').split_once('/')?;
    Some((head, tail.trim_start_matches('/')))
}

/// Parses `/{prefix}/{authToken}/{suffix}`.
pub fn parse_path(path: &str) -> Result<Path> {
    let quoted = Quoted(path);
    let Some((prefix, rest)) = split_segment(path) else {
        bail!("cannot find {{prefix}} in {quoted}; expecting /{{prefix}}/{{authToken}}/{{suffix}} format");
    };
    let Some((auth_token, suffix)) = split_segment(rest) else {
        bail!("cannot find {{authToken}} in {quoted}; expecting /{{prefix}}/{{authToken}}/{{suffix}} format");
    };
    Ok(Path { prefix: prefix.to_owned(), auth_token: auth_token.to_owned(), suffix: suffix.replace("//", "/") })
}

/// [`parse_path`] with the error texts of the cluster version.
pub fn parse_tenant_path(path: &str) -> Result<Path> {
    let quoted = Quoted(path);
    parse_path(path).map_err(|_| {
        let missing = if split_segment(path).is_none() { "prefix" } else { "tenantID" };
        anyhow!(
            "cannot find {{{missing}}} in {quoted}; expecting /{{prefix}}/{{tenantID}}/{{suffix}} format; {URL_FORMAT}"
        )
    })
}

/// Like [`parse_path`], but the tenant may be omitted from the path and given by the
/// `AccountID` and `ProjectID` headers instead; it defaults to `0:0`.
pub fn parse_path_and_headers(path: &str, headers: &Headers) -> Result<Path> {
    let quoted = Quoted(path);
    let Some((prefix, tail)) = split_segment(path) else {
        bail!(
            "cannot find {{prefix}} in {quoted}; expecting /{{prefix}}/{{suffix}} or /{{prefix}}/{{tenantID}}/{{suffix}} format; {URL_FORMAT}"
        );
    };
    if tail.is_empty() {
        bail!(
            "cannot find {{suffix}} in {quoted}; expecting /{{prefix}}/{{suffix}} or /{{prefix}}/{{tenantID}}/{{suffix}} format; {URL_FORMAT}"
        );
    }
    let (auth_token, suffix) = match tail.split_once('/') {
        Some((tenant, suffix)) if maybe_tenant_id(tenant) => (tenant.to_owned(), suffix.trim_start_matches('/')),
        _ => (tenant_id_from_headers(headers), tail),
    };
    Ok(Path { prefix: prefix.to_owned(), auth_token, suffix: suffix.replace("//", "/") })
}

/// A quick routing check; the tenant is validated later.
fn maybe_tenant_id(s: &str) -> bool {
    s == "multitenant" || s.find(':').is_some_and(|i| i > 0) || (!s.starts_with('+') && s.parse::<u32>().is_ok())
}

fn tenant_id_from_headers(headers: &Headers) -> String {
    let (account, project) = (headers.value("AccountID"), headers.value("ProjectID"));
    if account.is_empty() && project.is_empty() {
        return "0:0".to_owned();
    }
    if account == "multitenant" {
        return "multitenant".to_owned();
    }
    let or_zero = |s: &str| if s.is_empty() { "0".to_owned() } else { s.to_owned() };
    format!("{}:{}", or_zero(account), or_zero(project))
}

#[cfg(test)]
mod tests;
