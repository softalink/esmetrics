//! `lib/cgroup`: CPU and memory limits of the current cgroup.
mod cpu;
mod mem;
mod pids;
mod util;

pub use cpu::available_cpus;
pub use mem::{get_gogc, get_hierarchical_memory_limit, get_memory_limit, set_gogc};
pub use pids::get_pids_limit;
