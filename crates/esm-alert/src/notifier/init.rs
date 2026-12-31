//! The notifiers configured with flags or with a file.
use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_http::httputil::check_url;
use esm_http::promauth::{BasicAuthConfig, HttpClientConfig, OAuth2Config, Secret, TlsConfig};
use esm_http::url::Url;
use esm_protocol::promutil::Labels;
use esm_runtime::flagutil::{parse_json_map, register_secret_flag};
use esm_runtime::gofmt::Quoted;
use esm_runtime::{errorf, redact};
use esm_util::contextutil::Context;
use parking_lot::RwLock;

use super::alertmanager::ALERT_MANAGER_PATH;
use super::blackhole::BlackHoleNotifier;
use super::config::parse_config;
use super::config_watcher::ConfigWatcher;
use super::flags::*;
use super::{Alert, AlertManager, AlertUrlGenerator, Headers, Notifier, Notifiers, validate_templates};
use crate::templates::QueryFn;

/// How a target was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TargetType {
    Dns,
    Consul,
    Static,
}

impl std::fmt::Display for TargetType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            TargetType::Static => "static",
            TargetType::Consul => "consulSD",
            TargetType::Dns => "DNSSD",
        })
    }
}

/// A notifier with the labels from its discovery.
#[derive(Clone)]
pub struct Target {
    pub notifier: Arc<dyn Notifier>,
    /// Identifies the target. It may hold credentials.
    pub(super) url: String,
    /// For showing them: they don't hold credentials.
    pub labels: Labels<'static>,
}

pub(super) enum ActiveNotifiers {
    Static(Notifiers),
    /// The ones of `-notifier.config`.
    Watcher(Arc<ConfigWatcher>),
}

#[derive(Default)]
struct State {
    active: Option<ActiveNotifiers>,
    external_labels: BTreeMap<String, String>,
    external_url: String,
    generator: Option<AlertUrlGenerator>,
}

static STATE: RwLock<State> =
    RwLock::new(State { active: None, external_labels: BTreeMap::new(), external_url: String::new(), generator: None });

pub(super) fn swap_active_notifiers(active: Option<ActiveNotifiers>) -> Option<ActiveNotifiers> {
    std::mem::replace(&mut STATE.write().active, active)
}

/// The external labels and URL for templates.
pub(super) fn external_template_data() -> (BTreeMap<String, String>, String) {
    let state = STATE.read();
    (state.external_labels.clone(), state.external_url.clone())
}

/// The URL to the alert. [`init_alert_url_generator`] has to be called before.
pub fn alert_url(alert: &Alert) -> String {
    let generator = STATE.read().generator.clone();
    generator.map(|g| g(alert)).unwrap_or_default()
}

/// Sets the generator, and returns the previous one.
pub(super) fn swap_alert_url_generator(generator: Option<AlertUrlGenerator>) -> Option<AlertUrlGenerator> {
    std::mem::replace(&mut STATE.write().generator, generator)
}

/// Makes [`alert_url`] return links below `external_url`. Their path is the template `external_alert_source`, or by
/// default the page of the alert.
pub fn init_alert_url_generator(external_url: &Url, external_alert_source: &str, validate: bool) -> Result<()> {
    let external_url = external_url.to_string();
    if external_alert_source.is_empty() {
        swap_alert_url_generator(Some(Arc::new(move |a: &Alert| {
            format!("{external_url}/vmalert/alert?group_id={}&alert_id={}", a.group_id, a.id)
        })));
        return Ok(());
    }
    let template = BTreeMap::from([("tpl".to_owned(), external_alert_source.to_owned())]);
    if validate {
        validate_templates(&template)
            .with_context(|| format!("error validating source template {external_alert_source}"))?;
    }
    swap_alert_url_generator(Some(Arc::new(move |alert: &Alert| {
        let query: QueryFn = Arc::new(|_| Err(anyhow!("`query` template isn't supported for alert source template")));
        let (templated, result) = alert.exec_template(Some(query), &alert.labels, &template);
        if let Err(e) = result {
            errorf!("cannot template alert source: {:#}", e);
        }
        format!("{external_url}/{}", templated.get("tpl").map_or("", String::as_str))
    })));
    Ok(())
}

fn watcher() -> Option<Arc<ConfigWatcher>> {
    match &STATE.read().active {
        Some(ActiveNotifiers::Watcher(w)) => Some(Arc::clone(w)),
        _ => None,
    }
}

/// Applies the changes of `-notifier.config`, if any.
pub fn reload() -> Result<()> {
    watcher().map_or(Ok(()), |w| w.reload(&CONFIG_PATH.get()))
}

/// Must be called before the logger is initialized.
pub fn init_secret_flags() {
    if !SHOW_NOTIFIER_URL.get() {
        register_secret_flag("notifier.url");
    }
    register_secret_flag("notifier.headers");
}

/// Starts the notifiers of the flags, which are static, or of the file, which can be reloaded.
pub fn init(external_labels: BTreeMap<String, String>, external_url: &str) -> Result<()> {
    {
        let mut state = STATE.write();
        state.external_labels = external_labels;
        external_url.clone_into(&mut state.external_url);
    }
    Url::parse(external_url).context("failed to parse external URL")?;
    let (addrs, config_path) = (ADDRS.get(), CONFIG_PATH.get());
    if BLACK_HOLE.get() {
        if !addrs.is_empty() || !config_path.is_empty() {
            bail!("only one of -notifier.blackhole, -notifier.url and -notifier.config flags must be specified");
        }
        swap_active_notifiers(Some(ActiveNotifiers::Static(vec![Arc::new(BlackHoleNotifier::new())])));
        return Ok(());
    }
    if config_path.is_empty() && addrs.is_empty() {
        return Ok(());
    }
    if !config_path.is_empty() && !addrs.is_empty() {
        bail!("only one of -notifier.config or -notifier.url flags must be specified");
    }
    let active = if addrs.is_empty() {
        let config = parse_config(&config_path)?;
        let watcher = ConfigWatcher::new(config, generator()).context("failed to init config watcher")?;
        ActiveNotifiers::Watcher(Arc::new(watcher))
    } else {
        ActiveNotifiers::Static(notifiers_from_flags().context("failed to create notifier from flag values")?)
    };
    swap_active_notifiers(Some(active));
    Ok(())
}

fn generator() -> AlertUrlGenerator {
    Arc::new(alert_url)
}

fn notifiers_from_flags() -> Result<Notifiers> {
    let new_notifier = |(i, addr): (usize, &String)| {
        check_url(addr).with_context(|| format!("invalid notifier.url {}", Quoted(&redact::url(addr))))?;
        let url = format!("{}{ALERT_MANAGER_PATH}", addr.strip_suffix('/').unwrap_or(addr));
        let timeout = SEND_TIMEOUT.get().get_optional_arg(i);
        let notifier = AlertManager::new(&url, generator(), &http_config_from_flags(i)?, None, timeout)?;
        Ok(Arc::new(notifier) as Arc<dyn Notifier>)
    };
    ADDRS.get().iter().enumerate().map(new_notifier).collect()
}

/// The settings for the `-notifier.url` at `i`.
fn http_config_from_flags(i: usize) -> Result<HttpClientConfig> {
    let arg =
        |flag: &crate::flags::FlagVar<esm_runtime::flagutil::ArrayString>| flag.get().get_optional_arg(i).to_owned();
    // The params may hold credentials, so they aren't shown.
    let endpoint_params = parse_json_map(&arg(&OAUTH2_ENDPOINT_PARAMS))
        .map_err(|_| anyhow!("cannot parse JSON for -notifier.oauth2.endpointParams"))?;
    Ok(HttpClientConfig {
        tls_config: Some(TlsConfig {
            ca_file: arg(&TLS_CA_FILE),
            cert_file: arg(&TLS_CERT_FILE),
            key_file: arg(&TLS_KEY_FILE),
            server_name: arg(&TLS_SERVER_NAME),
            insecure_skip_verify: TLS_INSECURE_SKIP_VERIFY.get().get_optional_arg(i),
            ..TlsConfig::default()
        }),
        basic_auth: Some(BasicAuthConfig {
            username: arg(&BASIC_AUTH_USERNAME),
            username_file: arg(&BASIC_AUTH_USERNAME_FILE),
            password: Some(Secret(arg(&BASIC_AUTH_PASSWORD))),
            password_file: arg(&BASIC_AUTH_PASSWORD_FILE),
        }),
        bearer_token: Some(Secret(arg(&BEARER_TOKEN))),
        bearer_token_file: arg(&BEARER_TOKEN_FILE),
        oauth2: Some(OAuth2Config {
            client_id: arg(&OAUTH2_CLIENT_ID),
            client_secret: Some(Secret(arg(&OAUTH2_CLIENT_SECRET))),
            client_secret_file: arg(&OAUTH2_CLIENT_SECRET_FILE),
            endpoint_params: endpoint_params.unwrap_or_default(),
            scopes: arg(&OAUTH2_SCOPES).split(';').map(str::to_owned).collect(),
            token_url: arg(&OAUTH2_TOKEN_URL),
            ..OAuth2Config::default()
        }),
        headers: vec![arg(&HEADERS)],
        ..HttpClientConfig::default()
    })
}

pub(super) fn active_notifiers() -> Option<Notifiers> {
    if let Some(w) = watcher() {
        return Some(w.notifiers());
    }
    match &STATE.read().active {
        Some(ActiveNotifiers::Static(notifiers)) => Some(notifiers.clone()),
        _ => None,
    }
}

/// The targets by type; `None` if there is no notifier configured.
pub fn get_targets() -> Option<BTreeMap<TargetType, Vec<Target>>> {
    if let Some(w) = watcher() {
        return Some(w.targets());
    }
    // Static notifiers don't have labels.
    let target = |notifier: Arc<dyn Notifier>| Target { url: notifier.addr(), notifier, labels: Labels::default() };
    Some(BTreeMap::from([(TargetType::Static, active_notifiers()?.into_iter().map(target).collect())]))
}

/// Sends the alerts to all the notifiers. Returns the errors.
pub fn send(ctx: &Context, alerts: &[Alert], headers: &Headers) -> Vec<anyhow::Error> {
    // Global relabeling goes first.
    let relabeling = watcher().and_then(|w| w.alert_relabel_configs());
    let (alerts, labels): (Vec<Alert>, Vec<_>) = alerts
        .iter()
        .map(|a| (a, a.apply_relabeling_if_needed(relabeling.as_deref())))
        .filter(|(_, labels)| !labels.is_empty())
        .map(|(a, labels)| (a.clone(), labels))
        .unzip();
    let notifiers = active_notifiers().unwrap_or_default();
    let send = |n: &Arc<dyn Notifier>| {
        let result = n.send(ctx, &alerts, &labels, headers);
        result.with_context(|| format!("failed to send alerts to addr {}", Quoted(&n.addr())))
    };
    std::thread::scope(|s| {
        let threads: Vec<_> = notifiers.iter().map(|n| s.spawn(|| send(n))).collect();
        threads.into_iter().filter_map(|t| t.join().ok()?.err()).collect()
    })
}
