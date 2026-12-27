//! `lib/prefixfilter`: field names and prefixes ending with `*`.

pub(crate) fn is_wildcard_filter(filter: &str) -> bool {
    filter.ends_with('*')
}

pub(crate) fn match_filter(filter: &str, s: &str) -> bool {
    match filter.strip_suffix('*') {
        Some(prefix) => s.starts_with(prefix),
        None => filter == s,
    }
}

pub(crate) fn match_filters(filters: &[String], s: &str) -> bool {
    filters.iter().any(|f| match_filter(f, s))
}

pub(crate) fn match_all(filters: &[String]) -> bool {
    filters.iter().any(|f| f == "*")
}

/// Renames `s` by the rule `src` -> `dst`.
pub(crate) fn replace(src: &str, dst: &str, s: &str) -> String {
    let Some(src_prefix) = src.strip_suffix('*') else {
        return if s == src { dst } else { s }.to_owned();
    };
    let Some(suffix) = s.strip_prefix(src_prefix) else { return s.to_owned() };
    match dst.strip_suffix('*') {
        Some(dst_prefix) => format!("{dst_prefix}{suffix}"),
        None => dst.to_owned(),
    }
}
