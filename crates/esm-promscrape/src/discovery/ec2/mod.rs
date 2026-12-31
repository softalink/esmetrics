//! `lib/promscrape/discovery/ec2`.
mod az;
mod instance;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use esm_http::awsapi::{Config, ConfigOptions, Filter, get_filters_query_string};
use esm_http::promauth::{Secret, yaml};
use esm_protocol::promutil::Labels;
use esm_runtime::flag;
use parking_lot::Mutex;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use self::instance::{Reservation, parse_instances_response};
use super::common::{finish, int, opt_secret, opt_string, put_str, register, secret_or_null};
use super::lazy::Lazy;
use crate::discoveryutil::ConfigKey;
use crate::redact::{hide, redact_url};
use crate::yamlconv::{plain, put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.ec2SDCheckInterval", Duration::from_secs(60),
    "Interval for checking for changes in ec2. This works only if ec2_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#ec2_sd_configs for details");

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#ec2_sd_config>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    region: String,
    endpoint: String,
    sts_endpoint: String,
    access_key: String,
    secret_key: Option<Secret>,
    profile: String,
    role_arn: String,
    port: Option<i64>,
    filters: Vec<Filter>,
    az_filters: Vec<Filter>,
}

struct ApiConfig {
    aws: Config,
    instance_filters: Vec<Filter>,
    az_filters: Vec<Filter>,
    port: i64,
    az_map: Mutex<Option<Arc<HashMap<String, String>>>>,
}

fn get_reservations(api: &ApiConfig) -> Result<Vec<Reservation>> {
    let mut all = Vec::new();
    let mut page_token = String::new();
    let filters = get_filters_query_string(&api.instance_filters);
    loop {
        let data = api
            .aws
            .get_ec2_api_response("DescribeInstances", &filters, &page_token)
            .map_err(|e| anyhow!("cannot obtain instances: {e:#}"))?;
        let resp = parse_instances_response(&data).map_err(|e| anyhow!("cannot parse instance list: {e:#}"))?;
        all.extend(resp.reservation_set.items);
        if resp.next_page_token.is_empty() {
            return Ok(all);
        }
        page_token = resp.next_page_token;
    }
}

fn parse_filters(v: &Yaml) -> Result<Vec<Filter>> {
    if v.is_null() {
        return Ok(Vec::new());
    }
    v.as_vec().ok_or_else(|| anyhow!("filters must be a list"))?.iter().map(Filter::from_yaml).collect()
}

fn put_filters(h: &mut Hash, key: &str, filters: &[Filter]) {
    if filters.is_empty() {
        return;
    }
    let filter = |f: &Filter| {
        let mut m = Hash::new();
        put(&mut m, "name", text(f.name.as_str()));
        put(&mut m, "values", Yaml::Array(f.values.iter().map(|v| text(v.as_str())).collect()));
        Yaml::Hash(m)
    };
    put(h, key, Yaml::Array(filters.iter().map(filter).collect()));
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "ec2.SDConfig", |key, v| {
            let string = match key {
                "region" => &mut c.region,
                "endpoint" => &mut c.endpoint,
                "sts_endpoint" => &mut c.sts_endpoint,
                "access_key" => &mut c.access_key,
                "profile" => &mut c.profile,
                "role_arn" => &mut c.role_arn,
                _ => {
                    match key {
                        "secret_key" => c.secret_key = opt_secret(v, key)?,
                        "port" => c.port = if v.is_null() { None } else { Some(int(v, key)?) },
                        "filters" => c.filters = parse_filters(v)?,
                        "az_filters" => c.az_filters = parse_filters(v)?,
                        _ => return Ok(false),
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

impl Lazy for SdConfig {
    type Api = ApiConfig;

    fn key(&self) -> &ConfigKey {
        &self.key
    }

    fn new_api(&self, _base_dir: &str) -> Result<ApiConfig> {
        let sts = if self.sts_endpoint.is_empty() { &self.endpoint } else { &self.sts_endpoint };
        let secret_key = self.secret_key.clone().unwrap_or_default().0;
        let aws = Config::new(ConfigOptions {
            ec2_endpoint: self.endpoint.clone(),
            sts_endpoint: sts.clone(),
            region: self.region.clone(),
            role_arn: self.role_arn.clone(),
            access_key: self.access_key.clone(),
            secret_key: secret_key.clone(),
            service: "ec2".into(),
            profile: self.profile.clone(),
        })
        .map_err(|e| hide(&e, &[&secret_key]))?;
        Ok(ApiConfig {
            aws,
            instance_filters: self.filters.clone(),
            az_filters: self.az_filters.clone(),
            port: self.port.unwrap_or(80),
            az_map: Mutex::new(None),
        })
    }

    fn labels(&self, api: &ApiConfig) -> Result<Vec<Labels<'static>>> {
        let reservations = get_reservations(api).map_err(|e| {
            let mut text = format!("{e:#}");
            // A custom endpoint may carry credentials.
            if !self.endpoint.is_empty() {
                text = text.replace(&self.endpoint, &redact_url(&self.endpoint));
            }
            anyhow!("error when fetching instances data from EC2: {text}")
        })?;
        let az_map = az::get_az_map(api);
        let region = api.aws.region();
        let mut ms = Vec::new();
        for r in &reservations {
            for i in &r.instance_set.items {
                i.append_target_labels(&mut ms, &r.owner_id, region, api.port, &az_map);
            }
        }
        Ok(ms)
    }

    fn stop(_: &ApiConfig) {}

    fn yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put_str(&mut h, "region", &self.region);
        put_str(&mut h, "endpoint", &self.endpoint);
        put_str(&mut h, "sts_endpoint", &self.sts_endpoint);
        put_str(&mut h, "access_key", &self.access_key);
        if self.secret_key.is_some() {
            put(&mut h, "secret_key", secret_or_null(&self.secret_key));
        }
        put_str(&mut h, "profile", &self.profile);
        put_str(&mut h, "role_arn", &self.role_arn);
        if let Some(port) = self.port {
            put(&mut h, "port", plain(port));
        }
        put_filters(&mut h, "filters", &self.filters);
        put_filters(&mut h, "az_filters", &self.az_filters);
        finish(h)
    }
}

register!("ec2_sd_configs", SdConfig, SD_CHECK_INTERVAL);
