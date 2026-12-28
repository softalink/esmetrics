use super::*;

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn add_extra_labels_to_import_path_failure() {
    let f = |path: &str, extra_labels: &[&str]| {
        assert!(add_extra_labels_to_import_path(path, &strings(extra_labels)).is_err());
    };
    // bad incorrect format for extra label
    f("/api/v1/import", &["label=value", "bad_label_wo_value"]);
}

#[test]
fn add_extra_labels_to_import_path_success() {
    let f = |path: &str, extra_labels: &[&str], expected: &str| {
        assert_eq!(add_extra_labels_to_import_path(path, &strings(extra_labels)).unwrap(), expected);
    };

    // ok w/o extra labels
    f("/api/v1/import", &[], "/api/v1/import");

    // ok one extra label
    f("/api/v1/import", &["instance=host-1"], "/api/v1/import?extra_label=instance%3Dhost-1");

    // ok two extra labels
    f(
        "/api/v1/import",
        &["instance=host-2", "job=vmagent"],
        "/api/v1/import?extra_label=instance%3Dhost-2&extra_label=job%3Dvmagent",
    );

    // ok two extra with exist param
    f(
        "/api/v1/import?timeout=50",
        &["instance=host-2", "job=vmagent"],
        "/api/v1/import?timeout=50&extra_label=instance%3Dhost-2&extra_label=job%3Dvmagent",
    );

    // ok special chars in label value
    f("/api/v1/import", &["team=a&b"], "/api/v1/import?extra_label=team%3Da%26b");
}
