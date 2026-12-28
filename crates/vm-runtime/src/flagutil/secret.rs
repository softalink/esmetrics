//! Flags whose values are hidden in logs, `/flags` and `/metrics`.
use std::borrow::Cow;
use std::collections::BTreeSet;

use parking_lot::RwLock;

use super::all_flags;
use crate::redact;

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
    // Go registers the two pushmetrics flags when its package is initialized.
    // Unlike this function, Go's doesn't hide `*.oauth2.endpointParams`, which may hold credentials too.
    ["pass", "key", "secret", "token", "endpointparams"].iter().any(|w| s.contains(w))
        || matches!(s, "pushmetrics.url" | "pushmetrics.header")
        || SECRET_FLAGS.read().contains(s)
}

/// The value of the flag `name` as it may be shown: `secret` for a secret flag, otherwise without
/// URL credentials.
pub fn shown_flag_value<'a>(name: &str, value: &'a str) -> Cow<'a, str> {
    if is_secret_flag(&name.to_lowercase()) { Cow::Borrowed("secret") } else { redact::url(value) }
}

/// The command-line arguments `args` as they may be shown, one for each. Positional arguments
/// following a secret flag are hidden too, since they may be parts of its value.
pub fn redact_args(args: &[String]) -> Vec<String> {
    let flags = all_flags();
    let mut out = Vec::with_capacity(args.len());
    let mut args = args.iter().peekable();
    let mut after_secret = false;
    while let Some(arg) = args.next() {
        let body = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')).filter(|b| !b.is_empty());
        let Some(body) = body else {
            let hidden = after_secret && !arg.starts_with('-');
            out.push(if hidden { "secret".to_owned() } else { redact::url(arg).into_owned() });
            continue;
        };
        let (name, value) = body.split_once('=').map_or((body, None), |(n, v)| (n, Some(v)));
        after_secret = is_secret_flag(&name.to_lowercase());
        match value {
            Some(value) => {
                out.push(format!("{}{}", &arg[..arg.len() - value.len()], shown_flag_value(name, value)));
            }
            None => {
                out.push(arg.clone());
                // The value is the next argument, unless the flag is boolean. An unknown flag
                // which isn't secret doesn't take something looking like another flag.
                let takes_next = match flags.get(name) {
                    Some(flag) => !flag.is_bool(),
                    None => after_secret || args.peek().is_some_and(|a| !a.starts_with('-')),
                };
                if takes_next {
                    out.extend(args.next().map(|v| shown_flag_value(name, v).into_owned()));
                }
            }
        }
    }
    out
}
