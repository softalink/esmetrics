//! `lib/backup/actions`: backup, copy of a backup, and restore.
mod backup;
mod copy;
mod parallel;
mod pipe;
mod restore;
mod util;

pub use backup::Backup;
pub use copy::RemoteBackupCopy;
pub use restore::Restore;
pub use util::new_remote_fs;
