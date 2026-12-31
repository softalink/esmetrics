//! Request signing: <https://docs.ovh.com/gb/en/api/first-steps-with-ovh-api/>
use std::fmt::Write;
use std::net::IpAddr;

use anyhow::{Result, anyhow, bail};
use esm_http::client::Request;
use esm_runtime::{clock, warnf};
use serde::de::DeserializeOwned;
use sha1::{Digest, Sha1};

use super::ApiConfig;
use crate::discovery::common::from_json;

const SECOND: i64 = 1_000_000_000;

fn set_general_headers(api: &ApiConfig, req: &mut Request) {
    req.headers.set("X-Ovh-Application", &api.application_key);
    req.headers.set("Accept", "application/json");
    req.headers.set("User-Agent", "github.com/VictoriaMetrics/VictoriaMetrics");
}

fn get_server_time(api: &ApiConfig) -> Result<i64> {
    let resp = api
        .client
        .get_api_response_with_req_params("/auth/time", &|req| set_general_headers(api, req))
        .map_err(|e| anyhow!("failed to get server time from /auth/time: {e:#}"))?;
    std::str::from_utf8(&resp)
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| anyhow!("parse ovh response to timestamp failed: invalid syntax"))
}

/// The current time of the server, in seconds.
fn ovh_timestamp(api: &ApiConfig) -> i64 {
    let mut delta = api.time_delta.lock();
    if delta.is_none() {
        match get_server_time(api) {
            Ok(t) => *delta = Some(clock::now_nanos().saturating_sub(t.saturating_mul(SECOND))),
            Err(e) => warnf!("cannot get OVH server time, err: {:#}. using current timestamp.", e),
        }
    }
    clock::now_nanos().saturating_sub(delta.unwrap_or(0)) / SECOND
}

fn signature(application_secret: &str, consumer_key: &str, url: &str, timestamp: i64) -> String {
    let digest = Sha1::digest(format!("{application_secret}+{consumer_key}+GET+{url}++{timestamp}"));
    digest.iter().fold("$1$".to_owned(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The response of a signed `GET path`.
pub(super) fn get_signed<T: DeserializeOwned>(api: &ApiConfig, path: &str) -> Result<T> {
    let timestamp = ovh_timestamp(api);
    let url = format!("{}{path}", api.client.api_server());
    let signature = signature(&api.application_secret, &api.consumer_key, &url, timestamp);
    let resp = api
        .client
        .get_api_response_with_req_params(path, &|req| {
            set_general_headers(api, req);
            req.headers.set("X-Ovh-Timestamp", &timestamp.to_string());
            req.headers.set("X-Ovh-Consumer", &api.consumer_key);
            req.headers.set("X-Ovh-Signature", &signature);
        })
        .map_err(|e| anyhow!("cannot process {path}: {e:#}"))?;
    from_json(&resp).map_err(|e| anyhow!("cannot unmarshal response of {} bytes from {path}: {e}", resp.len()))
}

/// The host addresses of a list of addresses and prefixes.
pub(super) fn parse_ip_list(ips: &[String]) -> Result<Vec<IpAddr>> {
    let mut addresses = Vec::new();
    for ip in ips {
        let address = match ip.parse::<IpAddr>() {
            Ok(a) => a,
            Err(_) => {
                let prefix = ip.split_once('/').and_then(|(a, bits)| {
                    let a: IpAddr = a.parse().ok()?;
                    let bits: u32 = bits.parse().ok()?;
                    (bits <= if a.is_ipv4() { 32 } else { 128 }).then_some((a, bits))
                });
                let Some((a, bits)) = prefix else { bail!("could not parse IP addresses: {} bytes", ip.len()) };
                if bits != 32 {
                    continue;
                }
                a
            }
        };
        if !address.is_unspecified() {
            addresses.push(address);
        }
    }
    if addresses.is_empty() {
        bail!("could not parse IP addresses from ip List of {} entries", ips.len());
    }
    Ok(addresses)
}

/// The last IPv4 and IPv6 address of `ips`, as texts.
pub(super) fn ip_texts(ips: &[IpAddr]) -> (String, String) {
    let last = |v4: bool| ips.iter().rfind(|ip| ip.is_ipv4() == v4).map_or_else(String::new, ToString::to_string);
    (last(true), last(false))
}
