//! Flags whose values are hidden in logs, `/flags` and `/metrics`.
use std::collections::BTreeSet;

use parking_lot::RwLock;

static SECRET_FLAGS: RwLock<BTreeSet<String>> = RwLock::new(BTreeSet::new());

/// Registers `name` as secret. Call before starting logging.
pub fn register_secret_flag(name: &str) {
    SECRET_FLAGS.write().insert(name.to_lowercase());
}

/// For tests only.
pub fn unregister_all_secret_flags() {
    SECRET_FLAGS.write().clear();
}

/// Whether the lowercase flag name `s` holds a secret value.
pub fn is_secret_flag(s: &str) -> bool {
    ["pass", "key", "secret", "token"].iter().any(|w| s.contains(w)) || SECRET_FLAGS.read().contains(s)
}
