use vm_protocol::promutil::Labels;

/// Replaces anything which isn't valid in a label name with `_`, like Prometheus.
pub fn sanitize_label_name(name: &str) -> String {
    vm_protocol::promrelabel::sanitize_label_name(name)
}

/// `host:port`; the host may be a DNS name or an IPv4 or IPv6 address.
pub fn join_host_port(host: &str, port: impl std::fmt::Display) -> String {
    if is_ipv6_host(host) { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
}

pub fn is_ipv6_host(host: &str) -> bool {
    host.contains(':')
}

/// Puts an IPv6 address into square brackets.
pub fn escape_ipv6_host(host: &str) -> String {
    format!("[{host}]")
}

/// Fails unless `got`, with each label set sorted, equals `want`.
#[cfg(test)]
#[track_caller]
pub fn test_equal_labelss(got: &[Labels], want: &[Labels]) {
    let sorted: Vec<Labels> = got
        .iter()
        .map(|l| {
            let mut l = l.clone();
            l.sort();
            l
        })
        .collect();
    assert_eq!(sorted, want, "unexpected labels");
}

/// Adds `<prefix>tags`, the tags joined and surrounded by `tag_separator` so that regexps
/// needn't care about their positions, and `<prefix>tag_*` / `<prefix>tagpresent_*` for
/// each tag, so that relabeling can `labelmap` them.
pub fn add_tags_to_labels(labels: &mut Labels, tags: &[impl AsRef<str>], prefix: &str, tag_separator: &str) {
    let joined: Vec<&str> = tags.iter().map(AsRef::as_ref).collect();
    labels.add(
        format!("{prefix}tags"),
        format!("{tag_separator}{}{tag_separator}", joined.join(tag_separator)),
    );
    for tag in joined {
        let (k, v) = tag.split_once('=').unwrap_or((tag, ""));
        labels.add(sanitize_label_name(&format!("{prefix}tag_{k}")), v);
        labels.add(sanitize_label_name(&format!("{prefix}tagpresent_{k}")), "true");
    }
}
