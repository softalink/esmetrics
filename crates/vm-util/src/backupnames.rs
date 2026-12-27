//! `lib/backup/backupnames`.

/// Created at the beginning of the restore process and deleted at its end.
///
/// If this file exists, then it is unsafe to read the storage data, since it can be incomplete.
pub const RESTORE_IN_PROGRESS_FILENAME: &str = "restore-in-progress";

/// Created in backupmanager for starting the restore process. It is deleted after a successful restore.
pub const RESTORE_MARK_FILE_NAME: &str = "backup_restore.ignore";

/// Created in backupmanager for protecting a backup from deletion via the retention policy.
pub const PROTECT_MARK_FILE_NAME: &str = "backup_locked.ignore";

/// Created in the destination fs when a backup is complete.
pub const BACKUP_COMPLETE_FILENAME: &str = "backup_complete.ignore";

/// Contains metadata for the backup.
pub const BACKUP_METADATA_FILENAME: &str = "backup_metadata.ignore";
