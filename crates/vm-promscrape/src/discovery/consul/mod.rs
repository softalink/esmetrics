//! `lib/promscrape/discovery/consul`.
mod agent;
mod service_node;

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use vm_http::client::Response;
use vm_http::promauth::{BasicAuthConfig, Secret, yaml};
use vm_http::url::query_escape;
use vm_protocol::promutil::Labels;
use vm_runtime::{errorf, flag};
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

#[cfg(test)]
pub(crate) use self::agent::parse_agent;
pub(crate) use self::agent::{Agent, get_agent_info};
pub(crate) use self::service_node::Service;
pub(crate) use self::service_node::{ServiceNode, aggregated_status, parse_service_nodes};
use super::common::{
    HttpSettings, finish, opt_bool, opt_secret, opt_string, put_list, put_str, register, same, secret_or_null,
};
use super::watch::{Source, Watcher};
use crate::discoveryutil::{BLOCKING_CLIENT_READ_TIMEOUT, Client, ConfigKey, ConfigMap, Context};
use crate::yamlconv::{plain, put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.consulSDCheckInterval", Duration::from_secs(30),
    "Interval for checking for changes in Consul. This works only if consul_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#consul_sd_configs for details");
flag!(WAIT_TIME: Duration, "promscrape.consul.waitTime", Duration::ZERO,
    "Wait time used by Consul service discovery. Default value is used if not set");

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#consul_sd_config>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    server: String,
    token: Option<Secret>,
    datacenter: String,
    namespace: String,
    partition: String,
    scheme: String,
    username: String,
    password: Option<Secret>,
    settings: HttpSettings,
    services: Vec<String>,
    tags: Vec<String>,
    node_meta: BTreeMap<String, String>,
    tag_separator: Option<String>,
    allow_stale: Option<bool>,
    filter: String,
}

/// The `token`, else the one of the environment.
pub(crate) fn get_token(token: Option<&Secret>) -> Result<String> {
    if let Some(token) = token {
        return Ok(token.0.clone());
    }
    if let Ok(file) = std::env::var("CONSUL_HTTP_TOKEN_FILE")
        && !file.is_empty()
    {
        return std::fs::read_to_string(&file).with_context(|| {
            format!("cannot read consul token file {file:?}; probably, `token` arg is missing in `consul_sd_config`?")
        });
    }
    Ok(std::env::var("CONSUL_HTTP_TOKEN").unwrap_or_default())
}

/// The client of `server` with the Consul token and basic auth added to `settings`.
pub(crate) fn new_client(
    base_dir: &str,
    server: &str,
    scheme: &str,
    settings: &HttpSettings,
    token: Option<&Secret>,
    username: &str,
    password: &Option<Secret>,
) -> Result<Client> {
    let mut s = settings.clone();
    let token = get_token(token)?;
    if !token.is_empty() {
        if s.http.bearer_token.is_some() {
            bail!("cannot set both token and bearer_token configs");
        }
        s.http.bearer_token = Some(Secret(token));
    }
    if !username.is_empty() {
        if s.http.basic_auth.is_some() {
            bail!("cannot set both username and basic_auth configs");
        }
        s.http.basic_auth = Some(BasicAuthConfig {
            username: username.to_owned(),
            password: password.clone(),
            ..BasicAuthConfig::default()
        });
    }
    let mut api_server = if server.is_empty() { "localhost:8500".to_owned() } else { server.to_owned() };
    if !api_server.contains("://") {
        let scheme = match scheme {
            "" if s.http.tls_config.is_some() => "https",
            "" => "http",
            v => v,
        };
        api_server = format!("{scheme}://{api_server}");
    }
    s.new_client(base_dir, &api_server)
}

pub(crate) fn env_or(value: &str, name: &str) -> String {
    if value.is_empty() { std::env::var(name).unwrap_or_default() } else { value.to_owned() }
}

/// The longest wait of a blocking query.
fn max_wait_time() -> Duration {
    let mut d = BLOCKING_CLIENT_READ_TIMEOUT;
    d -= d / 8;
    d = d.min(Duration::from_secs(10 * 60));
    let wait = *WAIT_TIME.get();
    if wait > Duration::from_secs(1) && wait < d {
        d = wait;
    }
    d
}

/// Performs a blocking query for changes after `index`, which gets the index of the answer
/// from the `header` of the response.
pub(crate) fn get_blocking_api_response(
    ctx: &Context,
    client: &Client,
    path: &str,
    index: &mut i64,
    wait: Duration,
    header: &str,
) -> Result<Vec<u8>> {
    let path = format!("{path}&index={index}&wait={}s", wait.as_secs());
    let new_index = Cell::new(*index);
    let get_meta = |resp: &mut Response| {
        if resp.status != 200 {
            return;
        }
        let value = resp.headers.get(header).unwrap_or_default();
        if value.is_empty() {
            errorf!("cannot find {} header in response from {:?}", header, path);
            return;
        }
        match value.parse::<i64>() {
            Ok(v) if v < 1 => new_index.set(1),
            Ok(v) if new_index.get() > v => new_index.set(0),
            Ok(v) => new_index.set(v),
            Err(e) => errorf!("cannot parse {} header value in response from {:?}: {}", header, path, e),
        }
    };
    let data = client.get_blocking_api_response_ctx(ctx, &path, Some(&get_meta))?;
    *index = new_index.get();
    Ok(data)
}

pub(crate) fn should_collect_service_by_name(filter: &[String], name: &str) -> bool {
    filter.is_empty() || filter.iter().any(|f| f.to_lowercase() == name.to_lowercase())
}

struct Consul {
    client: Client,
    tag_separator: String,
    names_query_args: String,
    nodes_query_args: String,
    watch_services: Vec<String>,
    watch_tags: Vec<String>,
    interval: Duration,
}

impl Source for Consul {
    type Instances = Arc<Vec<ServiceNode>>;
    const NAME: &str = "Consul";
    const PACKAGE: &str = "consul";

    fn client(&self) -> &Client {
        &self.client
    }

    fn interval(&self) -> Duration {
        self.interval
    }

    fn service_names(&self, index: &mut i64) -> Result<Option<Vec<String>>> {
        let path = format!("/v1/catalog/services{}", self.names_query_args);
        let prev = *index;
        let ctx = self.client.context();
        let data = get_blocking_api_response(ctx, &self.client, &path, index, max_wait_time(), "X-Consul-Index")
            .map_err(|e| anyhow!("cannot perform blocking Consul API request at {path:?}: {e:#}"))?;
        if prev == *index {
            return Ok(None);
        }
        let m: BTreeMap<String, Vec<String>> = super::common::from_json(&data).map_err(|e| {
            anyhow!("cannot parse response from {path:?}: {e}; data={:?}", String::from_utf8_lossy(&data))
        })?;
        let wanted = |(name, tags): &(String, Vec<String>)| {
            should_collect_service_by_name(&self.watch_services, name)
                && self.watch_tags.iter().all(|t| tags.contains(t))
        };
        Ok(Some(m.into_iter().filter(wanted).map(|(name, _)| name).collect()))
    }

    fn instances(&self, ctx: &Context, service: &str, index: &mut i64) -> Result<Option<Self::Instances>> {
        let path = format!("/v1/health/service/{service}{}", self.nodes_query_args);
        let prev = *index;
        let data = get_blocking_api_response(ctx, &self.client, &path, index, max_wait_time(), "X-Consul-Index")
            .map_err(|e| anyhow!("cannot perform blocking Consul API request at {path:?}: {e:#}"))?;
        if prev == *index {
            return Ok(None);
        }
        Ok(Some(Arc::new(parse_service_nodes(&data)?)))
    }
}

type ApiConfig = Watcher<Consul>;

static CONFIG_MAP: LazyLock<ConfigMap<ApiConfig>> = LazyLock::new(ConfigMap::new);

fn new_api_config(sdc: &SdConfig, base_dir: &str) -> Result<ApiConfig> {
    let client = new_client(
        base_dir,
        &sdc.server,
        &sdc.scheme,
        &sdc.settings,
        sdc.token.as_ref(),
        &sdc.username,
        &sdc.password,
    )?;
    let datacenter = match sdc.datacenter.as_str() {
        "" => match get_agent_info(&client) {
            Ok(agent) => agent.config.datacenter,
            Err(e) => {
                client.stop();
                return Err(anyhow!("cannot obtain consul datacenter: {e:#}"));
            }
        },
        dc => dc.to_owned(),
    };
    let namespace = env_or(&sdc.namespace, "CONSUL_NAMESPACE");
    Ok(Watcher::new(new_source(sdc, client, &datacenter, &namespace)))
}

fn new_source(sdc: &SdConfig, client: Client, datacenter: &str, namespace: &str) -> Consul {
    let mut base = format!("?dc={}", query_escape(datacenter));
    if sdc.allow_stale.unwrap_or(true) {
        base.push_str("&stale");
    }
    if !namespace.is_empty() {
        base += &format!("&ns={}", query_escape(namespace));
    }
    if !sdc.partition.is_empty() {
        base += &format!("&partition={}", query_escape(&sdc.partition));
    }
    for (k, v) in &sdc.node_meta {
        base += &format!("&node-meta={}", query_escape(&format!("{k}:{v}")));
    }
    let mut nodes_query_args = base.clone();
    for tag in &sdc.tags {
        nodes_query_args += &format!("&tag={}", query_escape(tag));
    }
    let mut names_query_args = base;
    if !sdc.filter.is_empty() {
        names_query_args += &format!("&filter={}", query_escape(&sdc.filter));
    }
    Consul {
        client,
        tag_separator: sdc.tag_separator.clone().unwrap_or_else(|| ",".to_owned()),
        names_query_args,
        nodes_query_args,
        watch_services: sdc.services.clone(),
        watch_tags: sdc.tags.clone(),
        interval: (*SD_CHECK_INTERVAL.get()).max(Duration::from_secs(1)) / 2,
    }
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "consul.SDConfig", |key, v| {
            let string = match key {
                "server" => &mut c.server,
                "datacenter" => &mut c.datacenter,
                "namespace" => &mut c.namespace,
                "partition" => &mut c.partition,
                "scheme" => &mut c.scheme,
                "username" => &mut c.username,
                "filter" => &mut c.filter,
                _ => {
                    match key {
                        "token" => c.token = opt_secret(v, key)?,
                        "password" => c.password = opt_secret(v, key)?,
                        "services" => c.services = yaml::string_list(v, key)?,
                        "tags" => c.tags = yaml::string_list(v, key)?,
                        "node_meta" => c.node_meta = super::common::string_map(v, key)?,
                        "tag_separator" => c.tag_separator = opt_string(v, key)?,
                        "allow_stale" => c.allow_stale = opt_bool(v, key)?,
                        _ => return c.settings.set_yaml_field(key, v),
                    }
                    return Ok(true);
                }
            };
            *string = opt_string(v, key)?.unwrap_or_default();
            Ok(true)
        })?;
        Ok(c)
    }
}

impl super::SdConfig for SdConfig {
    fn get_labels(&self, base_dir: &str) -> Result<Vec<Labels<'static>>> {
        let cfg = CONFIG_MAP
            .get(&self.key, || new_api_config(self, base_dir))
            .map_err(|e| anyhow!("cannot get API config: {e:#}"))?;
        Ok(service_node::get_service_nodes_labels(&cfg.snapshot(), &cfg.source().tag_separator))
    }

    fn must_stop(&self) {
        if let Some(cfg) = CONFIG_MAP.delete(&self.key) {
            cfg.stop();
        }
    }

    fn to_yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put_str(&mut h, "server", &self.server);
        put(&mut h, "token", secret_or_null(&self.token));
        put(&mut h, "datacenter", text(self.datacenter.as_str()));
        put_str(&mut h, "namespace", &self.namespace);
        put_str(&mut h, "partition", &self.partition);
        put_str(&mut h, "scheme", &self.scheme);
        put(&mut h, "username", text(self.username.as_str()));
        put(&mut h, "password", secret_or_null(&self.password));
        self.settings.to_yaml(&mut h);
        put_list(&mut h, "services", &self.services);
        put_list(&mut h, "tags", &self.tags);
        if !self.node_meta.is_empty() {
            let mut m = Hash::new();
            self.node_meta.iter().for_each(|(k, v)| put(&mut m, k, text(v.as_str())));
            put(&mut h, "node_meta", Yaml::Hash(m));
        }
        if let Some(s) = &self.tag_separator {
            put(&mut h, "tag_separator", text(s.as_str()));
        }
        if let Some(v) = self.allow_stale {
            put(&mut h, "allow_stale", plain(v));
        }
        put_str(&mut h, "filter", &self.filter);
        finish(h)
    }

    fn eq_config(&self, other: &dyn super::SdConfig) -> bool {
        same(self, other)
    }
}

register!("consul_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests;
