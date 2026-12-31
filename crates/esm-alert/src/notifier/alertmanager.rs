//! Sending alerts to the API of an Alertmanager.
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use esm_gotemplate::time::RFC3339_NANO;
use esm_http::client::{Client as Http, Request};
use esm_http::promauth::{self, Config as AuthConfig, HttpClientConfig};
use esm_http::url::Url;
use esm_protocol::promrelabel::ParsedConfigs;
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics::{Counter, Histogram, Set, register_set, unregister_set};
use esm_runtime::{clock, redact};
use esm_util::contextutil::Context;
use esm_util::stringsutil::json_string;
use parking_lot::Mutex;

use super::alert::relabel;
use super::{Alert, Headers, Notifier};
use crate::datasource::Label;
use crate::esmalertutil::AuthConfigOptions;

pub(super) const ALERT_MANAGER_PATH: &str = "/api/v2/alerts";

/// Makes the URL to a single alert.
pub type AlertUrlGenerator = Arc<dyn Fn(&Alert) -> String + Send + Sync>;

pub(super) struct NotifierMetrics {
    set: Arc<Set>,
    pub alerts_sent: Arc<Counter>,
    alerts_send_errors: Arc<Counter>,
    alerts_send_duration: Arc<Histogram>,
}

impl NotifierMetrics {
    pub fn new(addr: &str) -> Self {
        let set = Arc::new(Set::new());
        register_set(&set);
        let name = |name: &str| format!("{name}{{addr={}}}", Quoted(addr));
        Self {
            alerts_sent: set.new_counter(&name("vmalert_alerts_sent_total")),
            alerts_send_errors: set.new_counter(&name("vmalert_alerts_send_errors_total")),
            alerts_send_duration: set.new_histogram(&name("vmalert_alerts_send_duration_seconds")),
            set,
        }
    }

    pub fn close(&self) {
        unregister_set(&self.set, true);
    }
}

pub struct AlertManager {
    addr: Url,
    generator: AlertUrlGenerator,
    client: Http,
    timeout: Duration,
    last_error: Mutex<String>,
    auth_cfg: AuthConfig,
    relabel_configs: Option<Arc<ParsedConfigs>>,
    metrics: NotifierMetrics,
}

impl AlertManager {
    pub fn new(
        url: &str,
        generator: AlertUrlGenerator,
        auth: &HttpClientConfig,
        relabel_configs: Option<Arc<ParsedConfigs>>,
        timeout: Duration,
    ) -> Result<AlertManager> {
        let tls = auth.tls_config.clone().unwrap_or_default();
        let transport = promauth::new_tls_transport(
            &tls.cert_file,
            &tls.key_file,
            &tls.ca_file,
            &tls.server_name,
            tls.insecure_skip_verify,
            "vmalert_notifier",
        )
        .with_context(|| format!("failed to create transport for alertmanager URL={}", Quoted(&redact::url(url))))?;
        let addr = Url::parse(url).context("provided incorrect notifier url")?;
        Ok(AlertManager {
            generator,
            client: Http::new(Arc::new(transport)),
            timeout,
            last_error: Mutex::default(),
            auth_cfg: auth_config(auth).context("failed to configure auth")?,
            relabel_configs,
            // Go shows the credentials with -notifier.showURL, while they are always hidden here.
            metrics: NotifierMetrics::new(&addr.redacted()),
            addr,
        })
    }

    fn post(&self, ctx: &Context, alerts: &[Alert], labels: &[Vec<Label>], headers: &Headers) -> Result<()> {
        let mut relabeled = Vec::with_capacity(alerts.len());
        for (alert, labels) in alerts.iter().zip(labels) {
            match &self.relabel_configs {
                None => relabeled.push((alert, labels.clone())),
                Some(configs) => {
                    let labels = relabel(configs, labels);
                    // Relabeling may drop the alert.
                    if !labels.is_empty() {
                        relabeled.push((alert, labels));
                    }
                }
            }
        }
        let body = request_body(&relabeled, &self.generator).into_bytes();
        let mut req = Request::from_url("POST", self.addr.clone()).with_body(body);
        req.headers.set("Content-Type", "application/json");
        req.context = Some(ctx.clone());
        req.deadline = (!self.timeout.is_zero()).then(|| Instant::now() + self.timeout);
        self.auth_cfg.set_headers(&mut req, true)?;
        // The headers of the group have a higher priority.
        for (name, value) in headers {
            req.headers.set(name, value);
        }
        let resp = self.client.send(req)?;
        if resp.status / 100 == 2 {
            return Ok(());
        }
        let (status, addr) = (resp.status, self.addr());
        let body = resp.bytes().with_context(|| format!("failed to read response from {}", Quoted(&addr)))?;
        bail!("invalid SC {status} from {}; response body: {}", Quoted(&addr), String::from_utf8_lossy(&body))
    }
}

/// The settings which Go passes on. `authorization` isn't among them.
fn auth_config(auth: &HttpClientConfig) -> Result<AuthConfig> {
    let secret = |s: &Option<promauth::Secret>| s.clone().unwrap_or_default().0;
    let ba = auth.basic_auth.clone().unwrap_or_default();
    let oauth = auth.oauth2.clone().unwrap_or_default();
    AuthConfigOptions::default()
        .with_basic_auth(&ba.username, &ba.username_file, &secret(&ba.password), &ba.password_file)
        .with_bearer(&secret(&auth.bearer_token), &auth.bearer_token_file)
        .with_oauth(
            &oauth.client_id,
            &secret(&oauth.client_secret),
            &oauth.client_secret_file,
            &oauth.token_url,
            &oauth.scopes.join(";"),
            oauth.endpoint_params,
        )
        .with_headers(&auth.headers.join("^^"))
        .new_config()
}

fn json_object<'a>(members: impl Iterator<Item = (&'a String, &'a String)>) -> String {
    let members: Vec<String> = members.map(|(k, v)| format!("{}:{}", json_string(k), json_string(v))).collect();
    format!("{{{}}}", members.join(","))
}

/// The request with the alerts and their labels.
fn request_body(alerts: &[(&Alert, Vec<Label>)], generator: &AlertUrlGenerator) -> String {
    let alert = |(alert, labels): &(&Alert, Vec<Label>)| {
        let time =
            |name: &str, t: esm_gotemplate::time::Time| format!("\"{name}\":{},", json_string(&t.format(RFC3339_NANO)));
        let ends_at = if alert.end.is_zero() { String::new() } else { time("endsAt", alert.end) };
        format!(
            "{{{}\"generatorURL\":{},{ends_at}\"labels\": {},\"annotations\": {}}}",
            time("startsAt", alert.start),
            json_string(&generator(alert)),
            json_object(labels.iter().map(|l| (&l.name, &l.value))),
            json_object(alert.annotations.iter()),
        )
    };
    format!("[{}]", alerts.iter().map(alert).collect::<Vec<_>>().join(","))
}

impl Notifier for AlertManager {
    fn send(&self, ctx: &Context, alerts: &[Alert], labels: &[Vec<Label>], headers: &Headers) -> Result<()> {
        if alerts.len() != labels.len() {
            return Err(anyhow!("mismatched number of alerts and label sets after global alert relabeling"));
        }
        self.metrics.alerts_sent.add(alerts.len() as u64);
        let start = clock::monotonic_nanos();
        let result = self.post(ctx, alerts, labels, headers);
        self.metrics.alerts_send_duration.update_duration(start);
        match &result {
            Ok(()) => self.last_error.lock().clear(),
            // The context is canceled on a shutdown and on an update of the group.
            Err(_) if ctx.is_canceled() => return Ok(()),
            Err(e) => {
                self.metrics.alerts_send_errors.add(alerts.len() as u64);
                *self.last_error.lock() = format!("{e:#}");
            }
        }
        result
    }

    fn addr(&self) -> String {
        self.addr.redacted()
    }

    fn last_error(&self) -> String {
        self.last_error.lock().clone()
    }

    fn close(&self) {
        self.metrics.close();
    }

    fn relabel_configs(&self) -> String {
        self.relabel_configs.as_ref().map(ToString::to_string).unwrap_or_default()
    }
}
