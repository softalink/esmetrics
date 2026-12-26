//! `lib/blockcache`, `lib/workingsetcache`, `lib/lrucache` and fastcache.
pub mod fastcache;
mod hash;

/// The number of CPUs available to the process, honoring affinity and cgroup quotas.
pub(crate) fn available_cpus() -> usize {
    std::thread::available_parallelism().map_or(1, std::num::NonZero::get)
}
