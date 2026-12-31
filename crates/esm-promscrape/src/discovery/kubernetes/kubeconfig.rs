//! The `kubeconfig_file` option.
use std::collections::HashMap;

use anyhow::{Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use esm_http::promauth::{BasicAuthConfig, Secret, TlsConfig, yaml};
use esm_http::proxy::ProxyUrl;
use yaml_rust2::Yaml;

use crate::discovery::common::parse_proxy_url;
use crate::redact::{read_file_or_http, redact_url};

/// What the API server and its auth need from a kubeconfig file.
#[derive(Default, PartialEq)]
pub(crate) struct KubeConfig {
    pub basic_auth: Option<BasicAuthConfig>,
    pub server: String,
    pub token: String,
    pub token_file: String,
    pub tls_config: Option<TlsConfig>,
    pub proxy_url: Option<ProxyUrl>,
}

impl std::fmt::Debug for KubeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KubeConfig")
            .field("basic_auth", &self.basic_auth)
            .field("server", &redact_url(&self.server))
            .field("token", &(!self.token.is_empty()).then_some("<secret>"))
            .field("token_file", &redact_url(&self.token_file))
            .field("tls_config", &self.tls_config)
            .field("proxy_url", &self.proxy_url)
            .finish()
    }
}

fn field<'a>(v: &'a Yaml, key: &str) -> Option<&'a Yaml> {
    // Plain keys are `Yaml::Real` in the trees of `esm_http`.
    let entries = yaml::mapping(v, "kubernetes.Config").ok()?;
    entries.into_iter().find(|(k, _)| k == key).map(|(_, v)| v).filter(|v| !v.is_null())
}

/// A scalar field; `""` if missing. The values aren't echoed, since they may be credentials.
fn string(v: &Yaml, key: &str) -> Result<String> {
    field(v, key)
        .map_or(Ok(String::new()), |v| yaml::string(v, key).map_err(|_| anyhow!("field {key:?} must be a string")))
}

/// The entries of the list `list`, each as its `name` and its `inner` mapping.
fn named<'a>(cfg: &'a Yaml, list: &str, inner: &str) -> Result<HashMap<String, &'a Yaml>> {
    let mut m = HashMap::new();
    for item in field(cfg, list).and_then(Yaml::as_vec).into_iter().flatten() {
        let name = string(item, "name")?;
        match field(item, inner) {
            Some(v) => m.insert(name, v),
            None => m.remove(&name),
        };
    }
    Ok(m)
}

fn decode(v: &Yaml, key: &str, from: &str) -> Result<Option<String>> {
    let data = string(v, key)?;
    if data.is_empty() {
        return Ok(None);
    }
    let raw = STANDARD
        .decode(data.replace(['\r', '\n'], ""))
        .map_err(|e| anyhow!("cannot base64-decode {key} from {from}: {e}"))?;
    Ok(Some(String::from_utf8_lossy(&raw).into_owned()))
}

fn unsupported(name: &str) -> anyhow::Error {
    anyhow!(
        "field {name:?} is not supported yet; if you feel it is needed please open a feature request at https://github.com/VictoriaMetrics/VictoriaMetrics/issues/new"
    )
}

fn validate(au: &Yaml) -> Result<()> {
    for name in ["exec", "act-as-uid", "act-as", "act-as-groups", "act-as-user-extra"] {
        if field(au, name).is_some() {
            return Err(unsupported(name));
        }
    }
    if !string(au, "password")?.is_empty() && string(au, "username")?.is_empty() {
        bail!("username cannot be empty, if password defined");
    }
    Ok(())
}

pub(crate) fn new_kube_config(path: &str) -> Result<KubeConfig> {
    let shown = redact_url(path);
    let data = read_file_or_http(path).map_err(|e| anyhow!("cannot read {shown:?}: {e:#}"))?;
    // The parse errors may quote the file, so only say that it cannot be parsed.
    let cfg = std::str::from_utf8(&data)
        .ok()
        .and_then(|s| yaml::parse(s).ok())
        .ok_or_else(|| anyhow!("cannot parse {shown:?}: invalid YAML"))?;
    build_kube_config(&cfg).map_err(|e| anyhow!("cannot build kubeConfig from {shown:?}: {e:#}"))
}

fn build_kube_config(cfg: &Yaml) -> Result<KubeConfig> {
    let auth_infos = named(cfg, "users", "user")?;
    let clusters = named(cfg, "clusters", "cluster")?;
    let contexts = named(cfg, "contexts", "context")?;
    let context_name = string(cfg, "current-context")?;
    let context = contexts.get(&context_name).ok_or_else(|| anyhow!("missing context {context_name:?}"))?;
    let cluster_name = string(context, "cluster")?;
    let cluster = clusters
        .get(&cluster_name)
        .ok_or_else(|| anyhow!("missing cluster config {cluster_name:?} at context {context_name:?}"))?;
    let server = string(cluster, "server")?;
    if server.is_empty() {
        bail!("missing kubernetes server address for config {cluster_name:?} at context {context_name:?}");
    }
    let auth_name = string(context, "user")?;
    let auth = auth_infos.get(&auth_name);
    if !auth_name.is_empty() && auth.is_none() {
        bail!("missing auth config {auth_name:?}");
    }
    let mut kc = KubeConfig { server, ..KubeConfig::default() };
    if let Some(au) = auth {
        validate(au).map_err(|e| anyhow!("invalid auth config {auth_name:?}: {e:#}"))?;
        if kc.server.starts_with("https://") {
            let mut tls = TlsConfig {
                ca_file: string(cluster, "certificate-authority")?,
                server_name: string(cluster, "tls-server-name")?,
                insecure_skip_verify: match field(cluster, "insecure-skip-tls-verify") {
                    Some(v) => yaml::boolean(v, "insecure-skip-tls-verify")?,
                    None => false,
                },
                cert_file: string(au, "client-certificate")?,
                key_file: string(au, "client-key")?,
                ..TlsConfig::default()
            };
            let from_cluster = format!("config {cluster_name:?} at context {context_name:?}");
            let from_user = format!("{auth_name:?}");
            tls.ca = decode(cluster, "certificate-authority-data", &from_cluster)?.unwrap_or_default();
            tls.cert = decode(au, "client-certificate-data", &from_user)?.unwrap_or_default();
            tls.key = decode(au, "client-key-data", &from_user)?.unwrap_or_default();
            kc.tls_config = Some(tls);
        }
        let (username, password) = (string(au, "username")?, string(au, "password")?);
        if !username.is_empty() || !password.is_empty() {
            let password = Some(Secret(password));
            kc.basic_auth = Some(BasicAuthConfig { username, password, ..BasicAuthConfig::default() });
        }
        kc.token = string(au, "token")?;
        kc.token_file = string(au, "tokenFile")?;
    }
    if let Some(v) = field(cluster, "proxy-url") {
        kc.proxy_url = parse_proxy_url(v)?;
    }
    Ok(kc)
}

#[cfg(test)]
#[path = "kubeconfig_tests.rs"]
mod tests;

#[cfg(test)]
mod debug_tests {
    use super::*;

    #[test]
    fn debug_output_hides_secrets() {
        let config = KubeConfig {
            server: "http://u:S3CRET1@h".into(),
            token: "S3CRET2".into(),
            token_file: "http://u:S3CRET3@h/t".into(),
            basic_auth: Some(BasicAuthConfig {
                password: Some(Secret("S3CRET4".into())),
                password_file: "http://u:S3CRET5@h/p".into(),
                ..Default::default()
            }),
            tls_config: Some(TlsConfig { key: "S3CRET6".into(), ..Default::default() }),
            proxy_url: Some("http://u:S3CRET7@proxy:1".parse().unwrap()),
        };
        let out = format!("{config:?}");
        assert!(!out.contains("S3CRET"), "{out}");
    }
}
