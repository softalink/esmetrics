//! `-search.maxWorkersPerQuery`.
use esm_runtime::{cgroup, flag};

flag!(MAX_WORKERS_PER_QUERY: i64, "search.maxWorkersPerQuery", default_max_workers(),
    "The maximum number of CPU cores a single query can use. The default value should work good for most cases. The flag can be set to lower values for improving performance of big number of concurrently executed queries. The flag can be set to bigger values for improving performance of heavy queries, which scan big number of time series (>10K) and/or big number of samples (>100M). There is no sense in setting this flag to values bigger than the number of CPU cores available on the system",
    hint = "CPU cores, capped at 32");

/// The number of CPU cores which can be used in parallel for processing an average query without
/// significant impact on inter-CPU communications.
const DEFAULT_WORKERS_LIMIT: usize = 32;

fn default_max_workers() -> i64 {
    cgroup::available_cpus().clamp(1, DEFAULT_WORKERS_LIMIT) as i64
}

/// The maximum number of concurrent workers of a query.
pub fn max_workers() -> usize {
    let cpus = cgroup::available_cpus().max(1);
    match usize::try_from(*MAX_WORKERS_PER_QUERY.get()) {
        Ok(n) if n > 0 => n.min(cpus),
        _ => default_max_workers() as usize,
    }
}
