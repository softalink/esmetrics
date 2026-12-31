//! `lib/snapshot`: creates and deletes snapshots through the API of VictoriaMetrics.
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_http::client::{Client, Request, Response};
use esm_http::promauth::new_tls_transport;
use esm_http::url::{Url, Values, query_unescape};
use esm_runtime::{flag, infof, redact};

use crate::Context;
use crate::net;

flag!(TLS_INSECURE_SKIP_VERIFY: bool, "snapshot.tlsInsecureSkipVerify", false,
    "Whether to skip tls verification when connecting to -snapshot.createURL");
flag!(TLS_CERT_FILE: String, "snapshot.tlsCertFile", String::new(),
    "Optional path to client-side TLS certificate file to use when connecting to -snapshot.createURL");
flag!(TLS_KEY_FILE: String, "snapshot.tlsKeyFile", String::new(),
    "Optional path to client-side TLS certificate key to use when connecting to -snapshot.createURL");
flag!(TLS_CA_FILE: String, "snapshot.tlsCAFile", String::new(),
    "Optional path to TLS CA file to use for verifying connections to -snapshot.createURL. By default, system CA is used");
flag!(TLS_SERVER_NAME: String, "snapshot.tlsServerName", String::new(),
    "Optional TLS server name to use for connections to -snapshot.createURL. By default, the server name from -snapshot.createURL is used");

/// Snapshots may take too much time, so the timeout is quite big.
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1571>
const TIMEOUT: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
struct Snapshot {
    status: String,
    snapshot: String,
    msg: String,
}

/// Creates a snapshot via the provided api endpoint and returns the snapshot name.
pub fn create(ctx: &Context, create_snapshot_url: &str) -> Result<String> {
    infof!("Creating snapshot");
    let (url, snap) = call(ctx, "-snapshot.createURL", create_snapshot_url, None)?;
    match snap.status.as_str() {
        "ok" => {
            infof!("Snapshot {} created", snap.snapshot);
            Ok(snap.snapshot)
        }
        "error" => bail!("snapshot status: {:?}; msg: {}", snap.status, shown(&url, &snap.msg)),
        status => bail!("snapshot status unknown: {status:?}"),
    }
}

/// Deletes a snapshot via the provided api endpoint.
pub fn delete(ctx: &Context, delete_snapshot_url: &str, snapshot_name: &str) -> Result<()> {
    infof!("Deleting snapshot {}", snapshot_name);
    let mut form = Values::default();
    form.set("snapshot", snapshot_name);
    let (url, snap) = call(ctx, "-snapshot.deleteURL", delete_snapshot_url, Some(form))?;
    match snap.status.as_str() {
        "ok" => {
            infof!("Snapshot {} deleted", snapshot_name);
            Ok(())
        }
        "error" => bail!("{}", shown(&url, &snap.msg).trim_matches('"')),
        status => bail!("snapshot status unknown: {status:?}"),
    }
}

/// Sends a POST request to the `api_url` given by the flag `name`.
fn call(ctx: &Context, name: &str, api_url: &str, form: Option<Values>) -> Result<(Url, Snapshot)> {
    // The parser quotes the URL in its errors.
    let url = Url::parse(api_url).map_err(|_| anyhow!("cannot parse {name}={:?}", redact::url(api_url)))?;
    let client = get_http_client(ctx).with_context(|| format!("cannot create http client for {name}"))?;
    let mut request = Request::from_url("POST", url.clone());
    if let Some(form) = form {
        request = request.with_body(form.encode().into_bytes());
        request.headers.set("Content-Type", "application/x-www-form-urlencoded");
    }
    ctx.check()?;
    let response = client.send(request)?;
    Ok((url.clone(), parse_response(&url, response)?))
}

fn parse_response(url: &Url, response: Response) -> Result<Snapshot> {
    let status = response.status;
    let body = response.bytes().with_context(|| format!("cannot read response from {:?}", url.redacted()))?;
    let text = shown(url, &String::from_utf8_lossy(&body));
    if status != 200 {
        bail!(
            "unexpected status code returned from {:?}: {status}; expecting 200; response body: {text}",
            url.redacted()
        );
    }
    let parse = || -> Result<Snapshot> {
        let json: serde_json::Value = serde_json::from_slice(&body)?;
        let mut snap = Snapshot::default();
        for (key, value) in json.as_object().context("expecting a JSON object")? {
            // Like encoding/json, ignore the case of the keys.
            let field = match key.to_ascii_lowercase().as_str() {
                "status" => &mut snap.status,
                "snapshot" => &mut snap.snapshot,
                "msg" => &mut snap.msg,
                _ => continue,
            };
            match value {
                serde_json::Value::String(s) => field.clone_from(s),
                serde_json::Value::Null => {}
                _ => bail!("the field {key:?} isn't a string"),
            }
        }
        Ok(snap)
    };
    parse().with_context(|| format!("cannot parse JSON response from {:?}; response body: {text}", url.redacted()))
}

/// Quotes `text` from the server, unless it reflects the credentials of `url`.
fn shown(url: &Url, text: &str) -> String {
    let mut secrets: Vec<String> = Vec::new();
    if let Some(user) = &url.user {
        secrets.push(user.username.clone());
        secrets.extend(user.password.clone());
    }
    for (name, value) in url.query().iter() {
        if redact::is_secret_name(name.as_bytes()) {
            secrets.push(value.to_owned());
        }
    }
    let decoded = query_unescape(text).unwrap_or_default();
    let is_leak = secrets.iter().any(|s| !s.is_empty() && (text.contains(s) || decoded.contains(s)));
    if is_leak { format!("{} bytes", text.len()) } else { format!("{text:?}") }
}

/// Returns a new HTTP client configured for snapshot operations. Its requests stop when `ctx` is canceled.
fn get_http_client(ctx: &Context) -> Result<Client> {
    let mut transport = new_tls_transport(
        TLS_CERT_FILE.get(),
        TLS_KEY_FILE.get(),
        TLS_CA_FILE.get(),
        TLS_SERVER_NAME.get(),
        *TLS_INSECURE_SKIP_VERIFY.get(),
        "vm_snapshot_client",
    )
    .context("failed to create transport")?;
    transport.dial = net::cancelable(ctx, transport.dial);
    let mut client = Client::new(Arc::new(transport));
    client.timeout = Some(TIMEOUT);
    Ok(client)
}

#[cfg(test)]
mod tests;
