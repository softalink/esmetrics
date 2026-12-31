//! `lib/buildinfo`: the version of the running binary.
use std::sync::OnceLock;

crate::flag!(VERSION_FLAG: bool, "version", false, "Show EsMetrics version");

static VERSION: OnceLock<String> = OnceLock::new();

/// Sets the version, which starts with upstream's name of the program. The binary calls this before anything reads [`version`].
pub fn set_version(v: &str) {
    // The first value wins, as for a link-time variable.
    let _ = VERSION.set(v.to_owned());
}

/// The version for the labels of metrics; empty unless set at build time via `VM_BUILD_VERSION` or with [`set_version`].
/// The official dashboards and alerts find the programs by upstream's name in it.
pub fn metrics_version() -> &'static str {
    VERSION.get_or_init(|| option_env!("VM_BUILD_VERSION").unwrap_or("").to_owned())
}

/// [`metrics_version`] with the program's own name, for everything else.
pub fn version() -> &'static str {
    static RENAMED: OnceLock<String> = OnceLock::new();
    RENAMED.get_or_init(|| renamed(metrics_version()))
}

/// The programs of upstream, and their names here. `vmalert` stands for `vmalert-tool`, too.
const PROGRAMS: [(&str, &str); 10] = [
    ("victoria-metrics", "esmetrics"),
    ("vmagent", "esmagent"),
    ("vmalert", "esmalert"),
    ("vmauth", "esmauth"),
    ("vmbackup", "esbackup"),
    ("vmctl", "esmctl"),
    ("vminsert", "esinsert"),
    ("vmrestore", "esrestore"),
    ("vmselect", "esselect"),
    ("vmstorage", "esstorage"),
];

fn renamed(v: &str) -> String {
    let name = PROGRAMS.iter().find_map(|(old, new)| Some((new, v.strip_prefix(old)?.strip_prefix('-')?)));
    match name {
        // The versions of this port have its name after the one of the program.
        Some((&"esmetrics", rest)) => format!("esmetrics-{}", rest.strip_prefix("esmetrics-").unwrap_or(rest)),
        Some((new, rest)) => format!("{new}-{rest}"),
        None => v.to_owned(),
    }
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
        println!("{}", version());
        std::process::exit(0);
    }
}

#[cfg(test)]
mod tests {
    use super::{renamed, short};

    #[test]
    fn extracts_short_version() {
        assert_eq!(
            short("victoria-metrics-20240101-v1.159.0-enterprise-cluster-0-gabc"),
            "v1.159.0-enterprise-cluster"
        );
        assert_eq!(short("vmrange v1.2.3"), "v1.2.3");
        assert_eq!(short("v1.2"), "");
    }

    #[test]
    fn version_starts_with_the_name_of_the_program() {
        assert_eq!(renamed("victoria-metrics-esmetrics-0.1.0-tags-v1.159.0"), "esmetrics-0.1.0-tags-v1.159.0");
        assert_eq!(
            renamed("victoria-metrics-20260101-000000-tags-v1.159.0"),
            "esmetrics-20260101-000000-tags-v1.159.0"
        );
        assert_eq!(
            renamed("vmalert-tool-esmetrics-0.1.0-tags-v1.159.0"),
            "esmalert-tool-esmetrics-0.1.0-tags-v1.159.0"
        );
        assert_eq!(
            renamed("vmselect-esmetrics-0.1.0-tags-v1.159.0-cluster"),
            "esselect-esmetrics-0.1.0-tags-v1.159.0-cluster"
        );
        assert_eq!(renamed("vmrange v1.2.3"), "vmrange v1.2.3");
        assert_eq!(renamed("v1.159.0"), "v1.159.0");
        assert_eq!(renamed(""), "");
    }
}
