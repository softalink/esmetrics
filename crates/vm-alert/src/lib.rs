//! Port of `app/vmalert`: evaluates alerting and recording rules against a datasource.
pub mod config;
pub mod datasource;
mod doublestar;
pub mod flags;
pub mod json;
pub mod notifier;
pub mod remoteread;
pub mod remotewrite;
pub mod rule;
pub mod templates;
#[cfg(test)]
mod testutil;
pub mod vmalert;
pub mod vmalertutil;

/// The start of the names of flags which linked crates declare, though vmalert doesn't have them.
const FOREIGN_FLAGS: [&str; 19] = [
    "cacheExpireDuration",
    "csvTrimTimestamp",
    "datadog.",
    "denyQueryTracing",
    "enableMetadata",
    "graphite",
    "import.",
    "influx",
    "insert.",
    "maxConcurrentInserts",
    "maxInsertRequestSize",
    "newrelic.",
    "opentelemetry.",
    "opentsdb",
    "prevCacheRemovalPercent",
    "promscrape.",
    "rpc.",
    "search.",
    "zabbixconnector.",
];

/// The flags of the service discovery for `-notifier.config`.
const DISCOVERY_FLAGS: [&str; 5] = [
    "promscrape.consul.waitTime",
    "promscrape.consulSDCheckInterval",
    "promscrape.discovery.concurrency",
    "promscrape.discovery.concurrentWaitTime",
    "promscrape.dnsSDCheckInterval",
];

/// Whether the flag belongs to a linked crate, but isn't one of vmalert.
pub fn is_foreign_flag(name: &str) -> bool {
    FOREIGN_FLAGS.iter().any(|prefix| name.starts_with(prefix)) && !DISCOVERY_FLAGS.contains(&name)
}

/// The start of the names of metrics which linked crates register, though vmalert doesn't have them.
const FOREIGN_METRICS: [&str; 18] = [
    "vm_concurrent_insert_",
    "vm_ingestserver_",
    "vm_memory_intensive_queries_total",
    "vm_promscrape_discovery_consulagent_",
    "vm_promscrape_discovery_kubernetes_",
    "vm_promscrape_discovery_linode_",
    "vm_promscrape_discovery_nomad_",
    "vm_promscrape_max_scrape_size_exceeded_errors_total",
    "vm_promscrape_scrape",
    "vm_promscrape_stale_samples_created_total",
    "vm_protoparser_blocks_read_total",
    "vm_protoparser_parse_errors_total",
    "vm_protoparser_process_errors_total",
    "vm_protoparser_read_calls_total",
    "vm_protoparser_read_errors_total",
    "vm_protoparser_unmarshal_errors_total",
    "vm_rejected_conns_total",
    "vm_too_big_rollup_results_total",
];

/// Whether the metric belongs to a linked crate, but isn't one of vmalert.
pub fn is_foreign_metric(name: &str) -> bool {
    FOREIGN_METRICS.iter().any(|prefix| name.starts_with(prefix))
}
