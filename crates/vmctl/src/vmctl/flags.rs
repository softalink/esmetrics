//! The command-line flags of the modes.
mod blocks;
mod common;
mod native;
mod sources;

pub use blocks::*;
pub use common::*;
pub use native::*;
pub use sources::*;

use crate::cli::Flag;

pub fn merge_flags(groups: Vec<Vec<Flag>>) -> Vec<Flag> {
    groups.into_iter().flatten().collect()
}
