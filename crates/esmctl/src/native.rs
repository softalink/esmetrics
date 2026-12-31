//! `app/vmctl/native`: exports and imports time series via the native protocol of VictoriaMetrics.
use std::fmt;
use std::io::Read;
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use esm_backup::Context;
use esm_http::client::{BodyStream, Client as HttpClient, Request, Response};
use esm_http::{Canceler, promauth};
use esm_runtime::metrics::Histogram;
use esm_runtime::{clock, counter, inventory, metrics, redact};
use serde::Deserialize;

use crate::gotime::Time;
use crate::json;
use crate::secrets::Masker;

const TENANTS_ADDR: &str = "admin/tenants";
const METRIC_NAMES_ADDR: &str = "api/v1/label/__name__/values";

counter!(IMPORT_REQUESTS_TOTAL, "vmctl_vm_native_requests_total{type=\"import\"}");
counter!(EXPORT_REQUESTS_TOTAL, "vmctl_vm_native_requests_total{type=\"export\"}");
counter!(EXPLORE_REQUESTS_TOTAL, "vmctl_vm_native_requests_total{type=\"explore\"}");
counter!(IMPORT_REQUEST_ERRORS_TOTAL, "vmctl_vm_native_request_errors_total{type=\"import\"}");
counter!(EXPORT_REQUEST_ERRORS_TOTAL, "vmctl_vm_native_request_errors_total{type=\"export\"}");
counter!(EXPLORE_REQUEST_ERRORS_TOTAL, "vmctl_vm_native_request_errors_total{type=\"explore\"}");

fn duration_histogram(request_type: &str) -> Arc<Histogram> {
    metrics::get_or_create_histogram(&format!("vmctl_vm_native_{request_type}_duration_seconds"))
}

inventory::submit! {
    metrics::Init(|| ["import", "export", "explore"].iter().for_each(|t| _ = duration_histogram(t)))
}

/// Represents request filter.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub match_: String,
    pub time_start: String,
    pub time_end: String,
    pub chunk: String,
    pub time_reverse: bool,
}

impl fmt::Display for Filter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\n\tfilter: match[]={}", self.match_)?;
        if !self.time_start.is_empty() {
            write!(f, "\n\tstart: {}", self.time_start)?;
        }
        if !self.time_end.is_empty() {
            write!(f, "\n\tend: {}", self.time_end)?;
        }
        Ok(())
    }
}

/// An HTTP client for exporting and importing time series via native protocol.
pub struct Client {
    pub auth_cfg: promauth::Config,
    pub addr: String,
    pub extra_labels: Vec<String>,
    pub http_client: HttpClient,
    /// Hides our credentials in the responses.
    pub masker: Masker,
}

/// The responses of the APIs for metric names and tenants.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Names {
    #[serde(deserialize_with = "json::null_to_default")]
    data: Vec<String>,
}

impl Client {
    /// The address without its password.
    pub fn shown_addr(&self) -> String {
        redact::url(&self.addr).into_owned()
    }

    fn new_request(ctx: &Context, method: &str, url: &str, params: &[(&str, &str)]) -> Result<Request> {
        let mut request =
            Request::new(method, url).with_context(|| format!("cannot create request to {:?}", redact::url(url)))?;
        if !params.is_empty() {
            let mut query = request.url.query();
            params.iter().for_each(|(name, value)| query.set(name, value));
            request.url.raw_query = query.encode();
        }
        request.cancel = Some(Canceler::from_channel(ctx.done().clone()));
        Ok(request)
    }

    /// Finds metric names by provided filter.
    pub fn explore(&self, ctx: &Context, f: &Filter, tenant_id: &str, start: Time, end: Time) -> Result<Vec<String>> {
        let start_time = clock::monotonic_nanos();
        EXPLORE_REQUESTS_TOTAL.inc();
        let url = match tenant_id {
            "" => format!("{}/{METRIC_NAMES_ADDR}", self.addr),
            tenant_id => format!("{}/select/{tenant_id}/prometheus/{METRIC_NAMES_ADDR}", self.addr),
        };
        let params = [("start", &*start.rfc3339()), ("end", &end.rfc3339()), ("match[]", &f.match_)];
        let result = Self::new_request(ctx, "GET", &url, &params).and_then(|request| {
            let response = self.send(request, 200).context("series request failed")?;
            self.decode_names(response).context("cannot decode series response")
        });
        if result.is_err() {
            EXPLORE_REQUEST_ERRORS_TOTAL.inc();
        }
        duration_histogram("explore").update_duration(start_time);
        result
    }

    /// Imports the data which are read from `body`.
    pub fn import(&self, ctx: &Context, url: &str, body: impl Read + Send + 'static) -> Result<()> {
        let start_time = clock::monotonic_nanos();
        IMPORT_REQUESTS_TOTAL.inc();
        let result = Self::new_request(ctx, "POST", url, &[]).and_then(|mut request| {
            request.body_stream = Some(BodyStream::new(body, None));
            self.send(request, 204).context("import request failed")
        });
        if result.is_err() {
            IMPORT_REQUEST_ERRORS_TOTAL.inc();
        }
        duration_histogram("import").update_duration(start_time);
        result.map(|_| ())
    }

    /// Makes request by provided filter and returns the reader of the data.
    pub fn export(&self, ctx: &Context, url: &str, f: &Filter) -> Result<Box<dyn Read + Send>> {
        let start_time = clock::monotonic_nanos();
        EXPORT_REQUESTS_TOTAL.inc();
        let mut params = vec![("match[]", f.match_.as_str())];
        params.extend([("start", &*f.time_start), ("end", &f.time_end)].iter().filter(|(_, value)| !value.is_empty()));
        let result = Self::new_request(ctx, "GET", url, &params).and_then(|mut request| {
            // disable compression since it is meaningless for native format
            request.headers.set("Accept-Encoding", "identity");
            self.send(request, 200).context("export request failed")
        });
        if result.is_err() {
            EXPORT_REQUEST_ERRORS_TOTAL.inc();
        }
        duration_histogram("export").update_duration(start_time);
        result.map(|response| response.body)
    }

    /// Discovers tenants by provided filter.
    pub fn get_source_tenants(&self, ctx: &Context, f: &Filter) -> Result<Vec<String>> {
        let params = [("start", &*f.time_start), ("end", &f.time_end)];
        let params: Vec<_> = params.into_iter().filter(|(_, value)| !value.is_empty()).collect();
        let request = Self::new_request(ctx, "GET", &format!("{}/{TENANTS_ADDR}", self.addr), &params)?;
        let response = self.send(request, 200).context("tenants request failed")?;
        let tenants = self.decode_names(response).context("cannot decode tenants response")?;
        // They become a part of the URLs for the source and the destination.
        if let Some(tenant) = tenants.iter().find(|tenant| !is_tenant(tenant)) {
            bail!("unexpected tenant {tenant:?} in the tenants response; want accountID:projectID");
        }
        Ok(tenants)
    }

    fn decode_names(&self, response: Response) -> Result<Vec<String>> {
        let names: Names = json::decode_first(response.body).map_err(|e| self.masker.mask_error(e))?;
        Ok(names.data)
    }

    fn send(&self, mut request: Request, expected_status: u16) -> Result<Response> {
        self.auth_cfg
            .set_headers(&mut request, true)
            .with_context(|| format!("failed to set headers for {:?}", self.shown_addr()))?;
        let response = self.http_client.send(request).context("unexpected error when performing request")?;
        let status = response.status;
        if status == expected_status {
            return Ok(response);
        }
        let body =
            response.bytes().with_context(|| format!("failed to read response body for status code {status}"))?;
        bail!("unexpected response code {status}: {}", self.masker.mask(&body))
    }
}

fn is_tenant(s: &str) -> bool {
    let (account_id, project_id) = s.split_once(':').unwrap_or((s, "0"));
    [account_id, project_id].iter().all(|id| id.bytes().all(|b| b.is_ascii_digit()) && id.parse::<u32>().is_ok())
}

#[cfg(test)]
mod tests {
    use super::is_tenant;

    #[test]
    fn tenants_hold_only_numbers() {
        for s in ["0", "12:34", "0:4294967295"] {
            assert!(is_tenant(s), "{s:?}");
        }
        for s in ["", ":", "1:", ":1", "+1:2", "1:2:3", "4294967296", "1/../2", "1:2?a=b", "multitenant"] {
            assert!(!is_tenant(s), "{s:?}");
        }
    }
}
