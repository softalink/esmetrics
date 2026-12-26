//! `lib/promscrape/discovery/consulagent`.
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Result, anyhow};
use vm_http::promauth::{Secret, yaml};
use vm_http::url::query_escape;
use vm_protocol::promutil::Labels;
use vm_runtime::flag;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::common::{
    HttpSettings, finish, from_json, opt_secret, opt_string, put_list, put_str, register, same, secret_or_null,
};
use super::consul::{self, Agent, Service, ServiceNode, aggregated_status, get_agent_info, parse_service_nodes};
use super::watch::{Source, Watcher};
use crate::discoveryutil::{
    Client, ConfigKey, ConfigMap, Context, add_tags_to_labels, join_host_port, sanitize_label_name,
};
use crate::yamlconv::{put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.consulagentSDCheckInterval", Duration::from_secs(30),
    "Interval for checking for changes in Consul Agent. This works only if consulagent_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#consulagent_sd_configs for details");

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#consul_sd_config>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    server: String,
    token: Option<Secret>,
    datacenter: String,
    namespace: String,
    scheme: String,
    username: String,
    password: Option<Secret>,
    settings: HttpSettings,
    services: Vec<String>,
    tag_separator: Option<String>,
    filter: String,
}

struct ConsulAgent {
    client: Client,
    agent: Agent,
    tag_separator: String,
    services_query_args: String,
    watch_services: Vec<String>,
    watch_datacenter: String,
}

impl Source for ConsulAgent {
    type Instances = Arc<Vec<ServiceNode>>;
    const NAME: &str = "Consul Agent";
    const PACKAGE: &str = "consulagent";

    fn client(&self) -> &Client {
        &self.client
    }

    fn interval(&self) -> Duration {
        (*SD_CHECK_INTERVAL.get()).max(Duration::from_secs(1))
    }

    fn service_names(&self, _index: &mut i64) -> Result<Option<Vec<String>>> {
        let path = format!("/v1/agent/services{}", self.services_query_args);
        let data = self
            .client
            .get_api_response(&path)
            .map_err(|e| anyhow!("cannot perform Consul Agent API request at {path:?}: {e:#}"))?;
        let m: BTreeMap<String, Service> = from_json(&data).map_err(|e| {
            anyhow!("cannot parse response from {path:?}: {e}; data={:?}", String::from_utf8_lossy(&data))
        })?;
        let wanted = |s: &Service| {
            s.datacenter == self.watch_datacenter
                && consul::should_collect_service_by_name(&self.watch_services, &s.service)
        };
        Ok(Some(m.into_values().filter(wanted).map(|s| s.service).collect()))
    }

    fn instances(&self, ctx: &Context, service: &str, _index: &mut i64) -> Result<Option<Self::Instances>> {
        let path = format!("/v1/agent/health/service/name/{service}");
        let data = self.client.get_api_response_with_params_ctx(ctx, &path, None, None)?;
        Ok(Some(Arc::new(parse_service_nodes(&data)?)))
    }
}

fn target_labels(sn: &ServiceNode, service_name: &str, tag_separator: &str, agent: &Agent) -> Labels<'static> {
    let s = &sn.service;
    let address = if s.address.is_empty() { &agent.member.addr } else { &s.address };
    let mut m = Labels::new(16);
    m.add("__address__", join_host_port(address, s.port));
    m.add("__meta_consulagent_address", &agent.member.addr);
    m.add("__meta_consulagent_dc", &agent.config.datacenter);
    m.add("__meta_consulagent_health", aggregated_status(&sn.checks));
    m.add("__meta_consulagent_namespace", &s.namespace);
    m.add("__meta_consulagent_node", &agent.config.node_name);
    m.add("__meta_consulagent_service", service_name);
    m.add("__meta_consulagent_service_address", &s.address);
    m.add("__meta_consulagent_service_id", &s.id);
    m.add("__meta_consulagent_service_port", s.port.to_string());
    add_tags_to_labels(&mut m, &s.tags, "__meta_consulagent_", tag_separator);
    for (prefix, map) in [
        ("__meta_consulagent_metadata_", &agent.meta),
        ("__meta_consulagent_service_metadata_", &s.meta),
        ("__meta_consulagent_tagged_address_", &sn.node.tagged_addresses),
    ] {
        for (k, v) in map {
            m.add(sanitize_label_name(&format!("{prefix}{k}")), v);
        }
    }
    for (k, v) in &s.tagged_addresses {
        let name = sanitize_label_name(&format!("__meta_consulagent_tagged_address_{k}"));
        m.add(name, format!("{}:{}", v.address, v.port));
    }
    m
}

type ApiConfig = Watcher<ConsulAgent>;

static CONFIG_MAP: LazyLock<ConfigMap<ApiConfig>> = LazyLock::new(ConfigMap::new);

fn new_api_config(sdc: &SdConfig, base_dir: &str) -> Result<ApiConfig> {
    let client = consul::new_client(
        base_dir,
        &sdc.server,
        &sdc.scheme,
        &sdc.settings,
        sdc.token.as_ref(),
        &sdc.username,
        &sdc.password,
    )?;
    let agent = match get_agent_info(&client) {
        Ok(agent) => agent,
        Err(e) => {
            client.stop();
            return Err(anyhow!("cannot obtain consul datacenter: {e:#}"));
        }
    };
    let datacenter = if sdc.datacenter.is_empty() { agent.config.datacenter.clone() } else { sdc.datacenter.clone() };
    // In the order of `url.Values.Encode`.
    let mut args = Vec::new();
    if !sdc.filter.is_empty() {
        args.push(format!("filter={}", query_escape(&sdc.filter)));
    }
    let namespace = consul::env_or(&sdc.namespace, "CONSUL_NAMESPACE");
    if !namespace.is_empty() {
        args.push(format!("ns={}", query_escape(&namespace)));
    }
    Ok(Watcher::new(ConsulAgent {
        client,
        agent,
        tag_separator: sdc.tag_separator.clone().unwrap_or_else(|| ",".to_owned()),
        services_query_args: format!("?{}", args.join("&")),
        watch_services: sdc.services.clone(),
        watch_datacenter: datacenter,
    }))
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "consulagent.SDConfig", |key, v| {
            let string = match key {
                "server" => &mut c.server,
                "datacenter" => &mut c.datacenter,
                "namespace" => &mut c.namespace,
                "scheme" => &mut c.scheme,
                "username" => &mut c.username,
                "filter" => &mut c.filter,
                _ => {
                    match key {
                        "token" => c.token = opt_secret(v, key)?,
                        "password" => c.password = opt_secret(v, key)?,
                        "services" => c.services = yaml::string_list(v, key)?,
                        "tag_separator" => c.tag_separator = opt_string(v, key)?,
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
        let source = cfg.source();
        let mut ms = Vec::new();
        for (name, nodes) in cfg.snapshot() {
            ms.extend(nodes.iter().map(|sn| target_labels(sn, &name, &source.tag_separator, &source.agent)));
        }
        Ok(ms)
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
        put_str(&mut h, "scheme", &self.scheme);
        put(&mut h, "username", text(self.username.as_str()));
        put(&mut h, "password", secret_or_null(&self.password));
        self.settings.to_yaml(&mut h);
        put_list(&mut h, "services", &self.services);
        if let Some(s) = &self.tag_separator {
            put(&mut h, "tag_separator", text(s.as_str()));
        }
        put_str(&mut h, "filter", &self.filter);
        finish(h)
    }

    fn eq_config(&self, other: &dyn super::SdConfig) -> bool {
        same(self, other)
    }
}

register!("consulagent_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests;
