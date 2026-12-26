//! `lib/blockcache`, `lib/workingsetcache`, `lib/lrucache` and fastcache.
pub mod blockcache;
pub mod fastcache;
mod hash;
mod last_access;
pub mod lrucache;
mod periodic;
pub mod workingsetcache;

/// The number of CPUs available to the process, honoring affinity and cgroup quotas.
pub(crate) fn available_cpus() -> usize {
    std::thread::available_parallelism().map_or(1, std::num::NonZero::get)
}
