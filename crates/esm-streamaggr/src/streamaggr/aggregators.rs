//! The set of aggregators loaded from one config.
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use esm_protocol::prompb::TimeSeries;
use esm_runtime::envtemplate;
use parking_lot::Mutex;

use super::PushFunc;
use super::aggregator::{Aggregator, new_aggregator};
use super::config::{Config, Options, parse_configs};

/// Aggregates the series passed to [`Aggregators::push`] and passes the results to the push func.
/// Must be stopped with [`Aggregators::must_stop`] (or dropped).
pub struct Aggregators {
    pub(super) list: Vec<Arc<Aggregator>>,
    /// The canonical form of the configs.
    config_data: String,
    file_path: String,
    push_func: PushFunc,
    opts: Options,
    alias: String,
    /// Aggregators taken over by a reload, which `must_stop` leaves running.
    reused: Mutex<Vec<Arc<Aggregator>>>,
}

/// Hides the credentials and the query of a url, which may hold secrets.
pub(super) fn redact_path(path: &str) -> String {
    if !esm_runtime::fscore::is_http_url(path) {
        return path.to_owned();
    }
    let Some((scheme, rest)) = path.split_once("://") else { return path.to_owned() };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    // An `@` further on may mean that an unescaped `/`, `?` or `#` of a password ended the
    // authority too early, so no part of the url is known to be safe.
    if tail.contains('@') {
        return format!("{scheme}://xxxxx");
    }
    let authority = match authority.rsplit_once('@') {
        Some((_, host)) => format!("xxxxx@{host}"),
        None => authority.to_owned(),
    };
    let tail = match tail.find(['?', '#']) {
        Some(n) => format!("{}?xxxxx", &tail[..n]),
        None => tail.to_owned(),
    };
    format!("{scheme}://{authority}{tail}")
}

/// Loads aggregators from the file or url at `path`. `alias` is the `url` label of their metrics.
pub fn load_from_file(path: &str, push_func: PushFunc, opts: Option<Options>, alias: &str) -> Result<Aggregators> {
    let data = read_config(path)?;
    let loaded = load(&data, path, push_func, opts.unwrap_or_default(), alias, None).map_err(|e| wrap(path, &e))?;
    loaded.ok_or_else(|| anyhow!("BUG: no aggregators loaded"))
}

/// Loads aggregators from `data`.
pub fn load_from_data(data: &[u8], push_func: PushFunc, opts: Option<Options>, alias: &str) -> Result<Aggregators> {
    let loaded = load(data, "inmemory", push_func, opts.unwrap_or_default(), alias, None)?;
    loaded.ok_or_else(|| anyhow!("BUG: no aggregators loaded"))
}

fn read_config(path: &str) -> Result<Vec<u8>> {
    let data = esm_http::client::read_file_or_http(path).map_err(|e| {
        let redacted = redact_path(path);
        // The cause may quote the url or parts of it.
        if redacted == path { e } else { anyhow!("cannot fetch {redacted:?}") }
    });
    Ok(envtemplate::replace_bytes(&data.context("cannot load aggregators")?))
}

fn wrap(path: &str, e: &anyhow::Error) -> anyhow::Error {
    anyhow!(
        "cannot initialize aggregators from {}: {e:#}; see https://docs.victoriametrics.com/victoriametrics/stream-aggregation/#stream-aggregation-config",
        esm_runtime::gofmt::Quoted(&redact_path(path))
    )
}

fn config_data(cfg: Option<&Config>) -> String {
    format!("{cfg:?}")
}

/// Returns `None` if `prev` has the same configs. Otherwise the aggregators of `prev` with an
/// unchanged config at the same position are taken over.
pub(super) fn load(
    data: &[u8],
    file_path: &str,
    push_func: PushFunc,
    opts: Options,
    alias: &str,
    prev: Option<&Aggregators>,
) -> Result<Option<Aggregators>> {
    let cfgs = parse_configs(data).context("cannot parse stream aggregation config")?;
    let marshaled: Vec<String> = cfgs.iter().map(|c| config_data(c.as_ref())).collect();
    let all = marshaled.join("\n");
    if prev.is_some_and(|p| p.config_data == all) {
        return Ok(None);
    }
    let path_label = redact_path(file_path);
    let mut list: Vec<Arc<Aggregator>> = Vec::with_capacity(cfgs.len());
    let mut reused = Vec::new();
    for (i, (cfg, marshaled)) in cfgs.iter().zip(marshaled).enumerate() {
        if let Some(a) = prev.and_then(|p| p.list.get(i)).filter(|a| a.config_data == marshaled) {
            list.push(Arc::clone(a));
            reused.push(Arc::clone(a));
            continue;
        }
        match new_aggregator(cfg.as_ref(), marshaled, &path_label, Arc::clone(&push_func), &opts, alias, i + 1) {
            Ok(a) => list.push(a),
            Err(e) => {
                // The reused aggregators stay with prev.
                for a in &list {
                    if !reused.iter().any(|r| Arc::ptr_eq(r, a)) {
                        a.must_stop();
                    }
                }
                return Err(e.context(format!("cannot initialize aggregator #{i}")));
            }
        }
    }
    if let Some(p) = prev {
        p.reused.lock().extend(reused);
    }
    Ok(Some(Aggregators {
        list,
        config_data: all,
        file_path: file_path.to_owned(),
        push_func,
        opts,
        alias: alias.to_owned(),
        reused: Mutex::new(Vec::new()),
    }))
}

impl Aggregators {
    /// The path of the config file, without the secrets a url may hold.
    pub fn file_path(&self) -> String {
        redact_path(&self.file_path)
    }

    /// Re-reads the config file. Returns `None` if the config hasn't changed. Otherwise returns
    /// new aggregators, which keep the state of the ones with unchanged configs at the same
    /// position (<https://github.com/VictoriaMetrics/VictoriaMetrics/issues/4810>); the caller
    /// then stops `self`.
    pub fn reload(&self) -> Result<Option<Aggregators>> {
        let path = &self.file_path;
        let data = read_config(path)?;
        load(&data, path, Arc::clone(&self.push_func), self.opts.clone(), &self.alias, Some(self))
            .map_err(|e| wrap(path, &e))
    }

    /// Returns true if there is at least one aggregator.
    pub fn is_enabled(&self) -> bool {
        !self.list.is_empty()
    }

    /// Stops the aggregators which weren't taken over by a reload.
    pub fn must_stop(&self) {
        let reused = self.reused.lock();
        for a in &self.list {
            if !reused.iter().any(|r| Arc::ptr_eq(r, a)) {
                a.must_stop();
            }
        }
    }

    /// Pushes `tss` to all the aggregators. `match_idxs[i]` is set to 1 if `tss[i]` was used by
    /// any of them, and to 0 otherwise.
    pub fn push(&self, tss: &[TimeSeries<'_, '_>], match_idxs: &mut Vec<u32>) {
        match_idxs.clear();
        match_idxs.resize(tss.len(), 0);
        // Serially, since parallel pushes cost CPU for little reduction of the lag:
        // https://github.com/VictoriaMetrics/VictoriaMetrics/issues/9878#issuecomment-5692311649
        for a in &self.list {
            a.push(tss, match_idxs);
        }
    }

    /// The numbers of skipped flushes and of samples ignored as too old of aggregator `i`.
    #[doc(hidden)]
    pub fn test_counters(&self, i: usize) -> (u64, u64) {
        self.list[i].test_counters()
    }
}

impl Drop for Aggregators {
    fn drop(&mut self) {
        self.must_stop();
    }
}
