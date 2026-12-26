//! `lib/buildinfo`: the version of the running binary.
use std::sync::OnceLock;

crate::flag!(VERSION_FLAG: bool, "version", false, "Show VictoriaMetrics version");

static VERSION: OnceLock<String> = OnceLock::new();

/// Sets the version. The binary calls this before anything reads [`version`].
pub fn set_version(v: &str) {
    // The first value wins, as for a link-time variable.
    let _ = VERSION.set(v.to_owned());
}

/// The version string; empty unless set at build time via `VM_BUILD_VERSION` or with [`set_version`].
pub fn version() -> &'static str {
    VERSION.get_or_init(|| option_env!("VM_BUILD_VERSION").unwrap_or("").to_owned())
}

/// The `vX.Y.Z[-enterprise][-cluster]` part of [`version`].
pub fn short_version() -> &'static str {
    short(version())
}

fn short(v: &str) -> &str {
    let digits = |s: &str| s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    for (start, _) in v.match_indices('v') {
        let mut end = start + 1;
        let matched = (0..3).all(|i| {
            if i > 0 {
                if !v[end..].starts_with('.') {
                    return false;
                }
                end += 1;
            }
            let n = digits(&v[end..]);
            end += n;
            n > 0
        });
        if matched {
            for suffix in ["-enterprise", "-cluster"] {
                if v[end..].starts_with(suffix) {
                    end += suffix.len();
                }
            }
            return &v[start..end];
        }
    }
    ""
}

/// Handles `-version`. Must be called after flag parsing.
pub fn init() {
    if *VERSION_FLAG.get() {
        eprintln!("{}", version());
        std::process::exit(0);
    }
}

#[cfg(test)]
mod tests {
    use super::short;

    #[test]
    fn extracts_short_version() {
        assert_eq!(
            short("victoria-metrics-20240101-v1.159.0-enterprise-cluster-0-gabc"),
            "v1.159.0-enterprise-cluster"
        );
        assert_eq!(short("vmrange v1.2.3"), "v1.2.3");
        assert_eq!(short("v1.2"), "");
    }
}
