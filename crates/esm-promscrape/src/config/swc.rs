//! The per-job settings and the construction of a target from its discovered labels.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use esm_http::auth::Token;
use esm_http::promauth::Config as AuthConfig;
use esm_http::proxy::ProxyUrl;
use esm_http::url::Url;
use esm_protocol::prompb::Label;
use esm_protocol::promrelabel::{ParsedConfigs, RelabelConfig, get_scrape_url, parse_relabel_configs, sort_labels};
use esm_protocol::promutil::Labels;
use esm_runtime::flagutil::parse_bytes;
use esm_runtime::gofmt::{Quoted, format_duration};
use esm_runtime::warnf;
use esm_util::timeutil::parse_duration;

use super::{GlobalConfig, ScrapeConfig};
use crate::cluster;
use crate::flags::*;
use crate::redact::{hide, redact_url, strip_userinfo};
use crate::scrapework::ScrapeWork;
use crate::targetstatus::{CompressedLabels, DropReason, dropped_targets};

const DEFAULT_SCRAPE_INTERVAL: Duration = Duration::from_secs(60);
const DEFAULT_SCRAPE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(crate) struct ScrapeWorkConfig {
    pub scrape_interval: Duration,
    pub scrape_interval_string: String,
    pub scrape_timeout: Duration,
    pub scrape_timeout_string: String,
    pub max_scrape_size: i64,
    pub job_name: String,
    pub metrics_path: String,
    pub scheme: String,
    pub params: BTreeMap<String, Vec<String>>,
    pub proxy_url: Option<ProxyUrl>,
    pub proxy_auth_config: Option<Arc<AuthConfig>>,
    pub auth_config: Option<Arc<AuthConfig>>,
    pub honor_labels: bool,
    pub honor_timestamps: bool,
    pub deny_redirects: bool,
    pub external_labels: Option<Arc<Labels<'static>>>,
    pub relabel_configs: Arc<ParsedConfigs>,
    pub metric_relabel_configs: Arc<ParsedConfigs>,
    pub sample_limit: i64,
    pub label_limit: i64,
    pub disable_compression: bool,
    pub disable_keep_alive: bool,
    pub stream_parse: bool,
    pub scrape_align_interval: Duration,
    pub scrape_offset: Duration,
    pub series_limit: i64,
    pub no_stale_markers: bool,
    pub(crate) target_scrape_timeout_limit_warned: AtomicBool,
}

fn positive(d: Option<esm_protocol::promutil::Duration>) -> Option<Duration> {
    d.map(|d| d.duration()).filter(|d| !d.is_zero())
}

fn parsed_relabel_configs(global: &[RelabelConfig], job: &[RelabelConfig]) -> Result<ParsedConfigs> {
    if global.is_empty() {
        return parse_relabel_configs(job);
    }
    let all: Vec<_> = global.iter().chain(job).cloned().collect();
    parse_relabel_configs(&all)
}

/// The secret values of a job, which `esm_http` may repeat in its errors.
fn secrets_of(sc: &ScrapeConfig) -> Vec<&str> {
    let (h, p) = (&sc.http_client_config, &sc.proxy_client_config);
    let mut secrets = Vec::new();
    for (bearer, az, ba, oauth2, headers) in [
        (&h.bearer_token, &h.authorization, &h.basic_auth, &h.oauth2, &h.headers),
        (&p.bearer_token, &p.authorization, &p.basic_auth, &p.oauth2, &p.headers),
    ] {
        let values = [
            bearer.as_ref(),
            az.as_ref().and_then(|a| a.credentials.as_ref()),
            ba.as_ref().and_then(|b| b.password.as_ref()),
            oauth2.as_ref().and_then(|o| o.client_secret.as_ref()),
        ];
        secrets.extend(values.into_iter().flatten().map(|s| s.0.as_str()));
        secrets.extend(headers.iter().map(String::as_str));
    }
    secrets
}

pub(super) fn get_scrape_work_config(
    sc: &ScrapeConfig,
    base_dir: &str,
    global: &GlobalConfig,
) -> Result<ScrapeWorkConfig> {
    let job_name = &sc.job_name;
    if job_name.is_empty() {
        bail!("missing `job_name` field in `scrape_config`");
    }
    let mut label_limit = sc.label_limit;
    if label_limit <= 0 {
        label_limit = global.label_limit.max(0);
    }
    let scrape_interval =
        positive(sc.scrape_interval).or_else(|| positive(global.scrape_interval)).unwrap_or(DEFAULT_SCRAPE_INTERVAL);
    let mut scrape_timeout =
        positive(sc.scrape_timeout).or_else(|| positive(global.scrape_timeout)).unwrap_or(DEFAULT_SCRAPE_TIMEOUT);
    if scrape_timeout > scrape_interval {
        // Like Prometheus, so that a slow target can miss only a single scrape.
        let (t, i) = (format_duration(scrape_timeout), format_duration(scrape_interval));
        warnf!(
            "scrape_timeout = {} exceeds scrape_interval = {} in the configuration for job {}. Limiting scrape_timeout from {} to {}. Check the job and global scrape settings",
            t,
            i,
            Quoted(job_name),
            t,
            i
        );
        scrape_timeout = scrape_interval;
    }
    let mut max_scrape_size = MAX_SCRAPE_SIZE.get().n;
    if !sc.max_scrape_size.is_empty() {
        let n = parse_bytes(&sc.max_scrape_size).map_err(|e| {
            anyhow!(
                "cannot parse `max_scrape_size` value {} for `job_name` {}`: {e}",
                Quoted(&sc.max_scrape_size),
                Quoted(job_name)
            )
        })?;
        if n > 0 {
            max_scrape_size = n;
        }
    }
    let metrics_path = if sc.metrics_path.is_empty() { "/metrics".to_owned() } else { sc.metrics_path.clone() };
    let mut scheme = sc.scheme.to_lowercase();
    if scheme.is_empty() {
        scheme = "http".to_owned();
    }
    if scheme != "http" && scheme != "https" {
        bail!(
            "unexpected `scheme` for `job_name` {}: {}; supported values: http or https",
            Quoted(job_name),
            Quoted(&scheme)
        );
    }
    let auth_config = sc
        .http_client_config
        .new_config(base_dir)
        .map_err(|e| hide(&e, &secrets_of(sc)))
        .with_context(|| format!("cannot parse auth config for `job_name` {}", Quoted(job_name)))?;
    let proxy_auth_config = sc
        .proxy_client_config
        .new_config(base_dir)
        .map_err(|e| hide(&e, &secrets_of(sc)))
        .with_context(|| format!("cannot parse proxy auth config for `job_name` {}", Quoted(job_name)))?;
    let relabel_configs = parsed_relabel_configs(&global.relabel_configs, &sc.relabel_configs)
        .with_context(|| format!("cannot parse `relabel_configs` for `job_name` {}", Quoted(job_name)))?;
    let metric_relabel_configs = parsed_relabel_configs(&global.metric_relabel_configs, &sc.metric_relabel_configs)
        .with_context(|| format!("cannot parse `metric_relabel_configs` for `job_name` {}", Quoted(job_name)))?;
    Ok(ScrapeWorkConfig {
        scrape_interval,
        scrape_interval_string: format_duration(scrape_interval),
        scrape_timeout,
        scrape_timeout_string: format_duration(scrape_timeout),
        max_scrape_size,
        job_name: job_name.clone(),
        metrics_path,
        scheme,
        params: sc.params.clone(),
        proxy_url: sc.proxy_url.clone(),
        proxy_auth_config: Some(Arc::new(proxy_auth_config)),
        auth_config: Some(Arc::new(auth_config)),
        honor_labels: sc.honor_labels,
        honor_timestamps: sc.honor_timestamps,
        deny_redirects: sc.http_client_config.follow_redirects == Some(false),
        external_labels: global.external_labels.as_ref().map(|l| Arc::new(l.clone())),
        relabel_configs: Arc::new(relabel_configs),
        metric_relabel_configs: Arc::new(metric_relabel_configs),
        sample_limit: if sc.sample_limit > 0 { sc.sample_limit } else { global.sample_limit },
        label_limit,
        disable_compression: sc.enable_compression.map_or(sc.disable_compression, |v| !v),
        disable_keep_alive: sc.disable_keep_alive,
        stream_parse: sc.stream_parse,
        scrape_align_interval: positive(sc.scrape_align_interval).unwrap_or_default(),
        scrape_offset: positive(sc.scrape_offset).unwrap_or_default(),
        series_limit: sc.series_limit.unwrap_or_else(series_limit_per_target),
        no_stale_markers: sc.no_stale_markers.unwrap_or_else(|| *NO_STALE_MARKERS.get()),
        target_scrape_timeout_limit_warned: AtomicBool::new(false),
    })
}

/// The labels a target starts relabeling with.
pub(crate) fn merge_labels(
    dst: &mut Labels<'static>,
    swc: &ScrapeWorkConfig,
    target: &str,
    extra_labels: Option<&Labels>,
    meta_labels: Option<&Labels>,
) {
    dst.add("job", &swc.job_name);
    dst.add("__address__", target);
    dst.add("__scheme__", &swc.scheme);
    dst.add("__metrics_path__", &swc.metrics_path);
    dst.add("__scrape_interval__", &swc.scrape_interval_string);
    dst.add("__scrape_timeout__", &swc.scrape_timeout_string);
    for (k, args) in &swc.params {
        if let Some(v) = args.first() {
            dst.add(format!("__param_{k}"), v);
        }
    }
    for src in [extra_labels, meta_labels].into_iter().flatten() {
        for l in &src.labels {
            dst.add(&l.name, &l.value);
        }
    }
    dst.remove_duplicates();
}

fn get(labels: &Labels, name: &str) -> String {
    String::from_utf8_lossy(labels.get(name)).into_owned()
}

fn int_label(labels: &Labels, name: &str, default: i64) -> Result<i64> {
    let s = get(labels, name);
    if s.is_empty() {
        return Ok(default);
    }
    s.parse().map_err(|e: std::num::ParseIntError| {
        use std::num::IntErrorKind::{NegOverflow, PosOverflow};
        let reason =
            if matches!(e.kind(), PosOverflow | NegOverflow) { "value out of range" } else { "invalid syntax" };
        anyhow!("cannot parse {name}={}: strconv.Atoi: parsing {}: {reason}", Quoted(&s), Quoted(&s))
    })
}

fn duration_label(labels: &Labels, name: &str) -> Result<Option<(String, i64)>> {
    let s = get(labels, name);
    if s.is_empty() {
        return Ok(None);
    }
    let d = parse_duration(&s).with_context(|| format!("cannot parse {name}={}", Quoted(&s)))?;
    Ok(Some((s, d)))
}

impl ScrapeWorkConfig {
    /// The target for the address `target`; `None` if relabeling or sharding drops it.
    pub(crate) fn get_scrape_work(
        &self,
        target: &str,
        extra_labels: Option<&Labels>,
        meta_labels: Option<&Labels>,
    ) -> Result<Option<Arc<ScrapeWork>>> {
        let mut labels = Labels::new(16);
        merge_labels(&mut labels, self, target, extra_labels, meta_labels);
        let discovered_interval = get(&labels, "__scrape_interval__");
        let discovered_timeout = get(&labels, "__scrape_timeout__");
        let original_labels = (!*DROP_ORIGINAL_LABELS.get()).then(|| Arc::new(CompressedLabels::new(&mut labels)));
        // The rules lend their strings to the labels.
        let mut labels: Labels<'_> = labels;
        self.relabel_configs.apply(&mut labels.labels, 0);
        // https://www.robustperception.io/life-of-a-label/
        labels.remove_meta_labels();

        let drop_target = |reason, member_nums| {
            dropped_targets().register(original_labels.clone(), &self.relabel_configs, reason, member_nums);
        };
        if labels.is_empty() {
            drop_target(DropReason::Relabeling, Vec::new());
            return Ok(None);
        }

        // Sharding looks at the relabeled labels, so that equal targets go to the same member.
        let members = *CLUSTER_MEMBERS_COUNT.get();
        if members > 1 {
            let mut key = Vec::new();
            cluster::append_scrape_work_key(&mut key, &labels);
            let replicas = *CLUSTER_REPLICATION_FACTOR.get();
            let nums = cluster::get_cluster_member_nums_for_scrape_work(&key, members, replicas);
            if !nums.contains(&cluster::member_id()) {
                drop_target(DropReason::Sharding, nums);
                return Ok(None);
            }
        }
        let (scrape_url, address) = get_scrape_url(&labels, &self.params);
        if scrape_url.is_empty() {
            drop_target(DropReason::MissingScrapeUrl, Vec::new());
            return Ok(None);
        }
        let shown_url = redact_url(&scrape_url);
        if let Some(e) = url_error(&scrape_url, &shown_url) {
            bail!("invalid target url={} for job={}: {e}", Quoted(&shown_url), Quoted(&self.job_name));
        }

        let tenant_id = get(&labels, "__tenant_id__");
        let auth_token = if tenant_id.is_empty() {
            None
        } else {
            Some(Token::parse(&tenant_id).with_context(|| {
                format!("cannot parse __tenant_id__={} for job={}", Quoted(&tenant_id), Quoted(&self.job_name))
            })?)
        };

        let mut scrape_interval = self.scrape_interval;
        let final_interval = duration_label(&labels, "__scrape_interval__")?;
        if let Some((s, d)) = &final_interval {
            if *d <= 0 {
                bail!("__scrape_interval__={} must be positive", Quoted(s));
            }
            scrape_interval = Duration::from_nanos(*d as u64);
        }
        let mut scrape_timeout = self.scrape_timeout;
        let final_timeout = duration_label(&labels, "__scrape_timeout__")?;
        if let Some((_, d)) = &final_timeout {
            scrape_timeout = Duration::from_nanos((*d).max(0) as u64);
        }
        let mut max_scrape_size = self.max_scrape_size;
        let s = get(&labels, "__max_scrape_size__");
        if !s.is_empty() {
            let n = parse_bytes(&s).map_err(|e| anyhow!("cannot parse __max_scrape_size__={}: {e}", Quoted(&s)))?;
            if n > 0 {
                max_scrape_size = n;
            }
        }
        let series_limit = int_label(&labels, "__series_limit__", self.series_limit)?;
        let sample_limit = int_label(&labels, "__sample_limit__", self.sample_limit)?;
        let label_limit = int_label(&labels, "__label_limit__", self.label_limit)?;
        let mut stream_parse = self.stream_parse;
        match get(&labels, "__stream_parse__").as_str() {
            "" => {}
            "1" | "t" | "T" | "true" | "TRUE" | "True" => stream_parse = true,
            "0" | "f" | "F" | "false" | "FALSE" | "False" => stream_parse = false,
            s => bail!(
                "cannot parse __stream_parse__={}: strconv.ParseBool: parsing {}: invalid syntax",
                Quoted(s),
                Quoted(s)
            ),
        }
        let unix_socket = get(&labels, "__unix_socket__");

        if scrape_timeout > scrape_interval {
            if !self.target_scrape_timeout_limit_warned.swap(true, Ordering::Relaxed) {
                let source = |configured: &str, discovered: &str, last: Option<&(String, i64)>| {
                    let last = last.map_or("", |(s, _)| s);
                    match () {
                        () if last != discovered => "modified by target relabeling",
                        () if discovered == configured => "inherited from job config",
                        () if meta_labels.is_none() => "modified by static_configs",
                        () => "modified by service discovery",
                    }
                };
                let (t, i) = (format_duration(scrape_timeout), format_duration(scrape_interval));
                warnf!(
                    "target {} in job {}: __scrape_interval__={} ({}), __scrape_timeout__={} ({}); timeout exceeds interval, limiting scrape_timeout from {} to {}. This warning is logged only once per job; other targets in this job may also be affected. Check the job's scrape configuration, discovery labels, and target relabeling rules",
                    Quoted(&redact_url(&address)),
                    Quoted(&self.job_name),
                    i,
                    source(&self.scrape_interval_string, &discovered_interval, final_interval.as_ref()),
                    t,
                    source(&self.scrape_timeout_string, &discovered_timeout, final_timeout.as_ref()),
                    t,
                    i
                );
            }
            scrape_timeout = scrape_interval;
        }

        labels.remove_labels_with_double_underscore_prefix();
        if labels.get("instance").is_empty() {
            // Unlike Go, without the credentials the address may carry, as labels are stored.
            labels.add("instance", strip_userinfo(&address));
        }
        let member_label = CLUSTER_MEMBER_LABEL.get();
        let member_num = CLUSTER_MEMBER_NUM.get();
        if !member_label.is_empty() && !member_num.is_empty() {
            labels.add(member_label, member_num);
        }
        sort_labels(&mut labels.labels);
        let labels = Labels { labels: labels.labels.iter().map(|l| Label::owned(&*l.name, &*l.value)).collect() };

        Ok(Some(Arc::new(ScrapeWork {
            scrape_url,
            scrape_interval,
            scrape_timeout,
            max_scrape_size,
            honor_labels: self.honor_labels,
            honor_timestamps: self.honor_timestamps,
            deny_redirects: self.deny_redirects,
            original_labels,
            labels,
            external_labels: self.external_labels.clone(),
            proxy_url: self.proxy_url.clone(),
            proxy_auth_config: self.proxy_auth_config.clone(),
            auth_config: self.auth_config.clone(),
            relabel_configs: Arc::clone(&self.relabel_configs),
            metric_relabel_configs: Arc::clone(&self.metric_relabel_configs),
            sample_limit,
            disable_compression: self.disable_compression,
            disable_keep_alive: self.disable_keep_alive,
            stream_parse,
            scrape_align_interval: self.scrape_align_interval,
            scrape_offset: self.scrape_offset,
            series_limit,
            label_limit,
            no_stale_markers: self.no_stale_markers,
            auth_token,
            unix_socket,
            job_name_original: self.job_name.clone(),
        })))
    }
}

/// Why `url` can't be parsed. The parser quotes the parts it rejects, which may be pieces of
/// a password, so the text is that for `shown`, the URL without its credentials.
fn url_error(url: &str, shown: &str) -> Option<String> {
    Url::parse(url).err()?;
    Some(match Url::parse(shown) {
        Err(e) => e.to_string(),
        Ok(_) => "cannot parse the URL".to_owned(),
    })
}

#[cfg(test)]
mod url_error_tests {
    use super::*;

    #[test]
    fn url_errors_quote_no_password() {
        for url in ["http://u:SK05/x@h/m", "http://u:SK06?x@h/m", "http://u:SK p@h/m"] {
            let e = url_error(url, &redact_url(url)).expect(url);
            assert!(!e.contains("SK"), "{e}");
        }
        let e = url_error("http://h:x/m", "http://h:x/m").unwrap();
        assert!(e.contains(r#"invalid port ":x" after host"#), "{e}");
        assert_eq!(url_error("http://h/m", "http://h/m"), None);
    }
}
