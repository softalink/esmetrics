//! `lib/promscrape/discovery/dns`.
use std::io;
use std::net::IpAddr;
use std::time::Duration;

use anyhow::{Result, bail};
use esm_http::netutil::dns::{Resolver, resolver};
use esm_http::promauth::yaml;
use esm_protocol::promutil::Labels;
use esm_runtime::{errorf, flag};
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::common::{finish, int, opt_string, put_str, register, same};
use crate::discoveryutil::join_host_port;
use crate::yamlconv::{plain, put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.dnsSDCheckInterval", Duration::from_secs(30),
    "Interval for checking for changes in dns. This works only if dns_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#dns_sd_configs for details");

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#dns_sd_config>
#[derive(Default, PartialEq)]
struct SdConfig {
    names: Vec<String>,
    r#type: String,
    port: Option<i64>,
}

/// Looks all the names up at once; failed lookups are logged and skipped.
fn lookup_all<'a, T: Send>(
    names: &'a [String],
    what: &str,
    lookup: impl Fn(&str) -> io::Result<T> + Sync,
) -> Vec<(&'a str, T)> {
    let lookup = &lookup;
    let results: Vec<_> = std::thread::scope(|s| {
        let handles: Vec<_> = names.iter().map(|name| (name, s.spawn(move || lookup(name)))).collect();
        handles.into_iter().map(|(name, h)| (name, h.join())).collect()
    });
    let found = |(name, result): (&'a String, std::thread::Result<io::Result<T>>)| match result {
        Ok(Ok(v)) => Some((name.as_str(), v)),
        Ok(Err(e)) => {
            errorf!("dns_sd_config: skipping {} lookup for {:?} because of error: {}", what, name, e);
            None
        }
        Err(e) => std::panic::resume_unwind(e),
    };
    results.into_iter().filter_map(found).collect()
}

fn mx_labels(name: &str, target: &str, port: i64) -> Labels<'static> {
    let mut m = Labels::new(3);
    m.add("__address__", join_host_port(target, port));
    m.add("__meta_dns_name", name);
    m.add("__meta_dns_mx_record_target", target);
    m
}

fn addr_labels(name: &str, target: &str, port: i64) -> Labels<'static> {
    let mut m = Labels::new(4);
    m.add("__address__", join_host_port(target, port));
    m.add("__meta_dns_name", name);
    m.add("__meta_dns_srv_record_target", target);
    m.add("__meta_dns_srv_record_port", port.to_string());
    m
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "dns.SDConfig", |key, v| {
            match key {
                "names" => c.names = yaml::string_list(v, key)?,
                "type" => c.r#type = opt_string(v, key)?.unwrap_or_default(),
                "port" => c.port = if v.is_null() { None } else { Some(int(v, key)?) },
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(c)
    }

    fn lookup(&self, resolver: &dyn Resolver) -> Result<Vec<Labels<'static>>> {
        if self.names.is_empty() {
            bail!("`names` cannot be empty in `dns_sd_config`");
        }
        let typ = if self.r#type.is_empty() { "SRV".to_owned() } else { self.r#type.to_uppercase() };
        let mut ms = Vec::new();
        match typ.as_str() {
            "SRV" => {
                for (name, records) in lookup_all(&self.names, "SRV", |n| resolver.lookup_srv(n)) {
                    let target = |r: &esm_http::netutil::dns::SrvRecord| {
                        addr_labels(name, r.target.trim_end_matches('.'), i64::from(r.port))
                    };
                    ms.extend(records.iter().map(target));
                }
            }
            "MX" => {
                let port = self.port.unwrap_or(25);
                for (name, records) in lookup_all(&self.names, "MX", |n| resolver.lookup_mx(n)) {
                    ms.extend(records.iter().map(|r| mx_labels(name, r.host.trim_end_matches('.'), port)));
                }
            }
            "A" | "AAAA" => {
                let Some(port) = self.port else { bail!("missing `port` in `dns_sd_config` for `type: {typ}`") };
                for (name, ips) in lookup_all(&self.names, &typ, |n| resolver.lookup_ip(n)) {
                    let wanted = ips.iter().map(IpAddr::to_canonical).filter(|ip| ip.is_ipv4() == (typ == "A"));
                    ms.extend(wanted.map(|ip| addr_labels(name, &ip.to_string(), port)));
                }
            }
            _ => bail!("unexpected `type` in `dns_sd_config`: {typ:?}; supported values: SRV, A, AAAA"),
        }
        Ok(ms)
    }
}

impl super::SdConfig for SdConfig {
    fn get_labels(&self, _base_dir: &str) -> Result<Vec<Labels<'static>>> {
        self.lookup(resolver().as_ref())
    }

    fn to_yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put(&mut h, "names", Yaml::Array(self.names.iter().map(|n| text(n.as_str())).collect()));
        put_str(&mut h, "type", &self.r#type);
        if let Some(port) = self.port {
            put(&mut h, "port", plain(port));
        }
        finish(h)
    }

    fn eq_config(&self, other: &dyn super::SdConfig) -> bool {
        same(self, other)
    }
}

register!("dns_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use esm_http::netutil::dns::{MxRecord, SrvRecord};

    use super::*;

    struct Fake;

    impl Resolver for Fake {
        fn lookup_srv(&self, name: &str) -> io::Result<Vec<SrvRecord>> {
            if name == "missing" {
                return Err(io::Error::other("no such host"));
            }
            Ok(vec![SrvRecord { target: "a.example.com.".into(), port: 80, priority: 0, weight: 0 }])
        }
        fn lookup_ip(&self, _: &str) -> io::Result<Vec<IpAddr>> {
            Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)), "::1".parse().unwrap()])
        }
        fn lookup_mx(&self, _: &str) -> io::Result<Vec<MxRecord>> {
            Ok(vec![MxRecord { host: "mx.example.com.".into(), pref: 1 }])
        }
    }

    #[test]
    fn discovers_each_record_type() {
        let f = |typ: &str, port: Option<i64>| {
            let sdc = SdConfig { names: vec!["x".into(), "missing".into()], r#type: typ.into(), port };
            let labels = sdc.lookup(&Fake).unwrap();
            labels.iter().map(|l| String::from_utf8_lossy(l.get("__address__")).into_owned()).collect::<Vec<_>>()
        };
        assert_eq!(f("", None), ["a.example.com:80"]);
        assert_eq!(f("mx", None), ["mx.example.com:25", "mx.example.com:25"]);
        assert_eq!(f("A", Some(9)), ["10.0.0.1:9", "10.0.0.1:9"]);
        assert_eq!(f("AAAA", Some(9)), ["[::1]:9", "[::1]:9"]);
        for (typ, port) in [("A", None), ("TXT", Some(1))] {
            let sdc = SdConfig { names: vec!["x".into()], r#type: typ.into(), port };
            assert!(sdc.lookup(&Fake).is_err(), "{typ}");
        }
        assert!(SdConfig::default().lookup(&Fake).is_err());
    }
}
