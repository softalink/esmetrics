//! Merge keys (`<<`) in relabel configs behave as in `yaml.UnmarshalStrict` of yaml.v2. The
//! expectations come from Go.
use esm_protocol::promrelabel::{relabel_configs_from_yaml, relabel_configs_to_yaml};

fn round_trip(data: &str) -> Result<String, String> {
    let rcs = relabel_configs_from_yaml(data.as_bytes()).map_err(|e| format!("{e:#}"))?;
    Ok(relabel_configs_to_yaml(&rcs))
}

const A: &str = "- &a {action: keep, regex: a, source_labels: [x]}\n";
const KEEP_A: &str = "- action: keep\n  source_labels: [x]\n  regex: a\n";

#[test]
fn merge_keys_apply_in_document_order() {
    let drop_b = "- action: drop\n  source_labels: [\"y\"]\n  regex: b\n";
    for (rest, want) in [
        ("- {<<: *a, regex: b}\n", "- action: keep\n  source_labels: [x]\n  regex: b\n".to_owned()),
        // A merge which follows a key replaces it.
        ("- {regex: b, <<: *a}\n", KEEP_A.to_owned()),
        ("- <<: *a\n  <<: {regex: c}\n", "- action: keep\n  source_labels: [x]\n  regex: c\n".to_owned()),
    ] {
        assert_eq!(round_trip(&format!("{A}{rest}")), Ok(format!("{KEEP_A}{want}")), "{rest}");
    }
    // The earlier maps of a list take precedence.
    let data = format!("{A}- &b {{action: drop, regex: b, source_labels: [y]}}\n- <<: [*a, *b]\n");
    assert_eq!(round_trip(&data), Ok(format!("{KEEP_A}{drop_b}{KEEP_A}")));
    let data = "- {<<: {action: keep}, !!merge <<: {regex: z}, source_labels: [q]}\n";
    assert_eq!(round_trip(data), Ok("- action: keep\n  source_labels: [q]\n  regex: z\n".to_owned()));
    let data = "- {action: graphite, match: 'a.*', labels: {<<: {j: a}, k: c}}\n";
    assert!(round_trip(data).unwrap().contains("j: a\n    k: c\n"));
}

#[test]
fn bad_merges_are_rejected() {
    for (data, want) in [
        ("- <<: foo\n  action: keep\n", "map merge requires map or sequence of maps as the value"),
        ("- <<: [foo]\n  action: keep\n", "map merge requires map or sequence of maps as the value"),
        ("- <<: {bogus: 1}\n  action: keep\n", "field bogus not found"),
        // A quoted `<<` is an ordinary key.
        ("- {\"<<\": {action: keep}}\n", "field << not found"),
        ("- {action: graphite, labels: {<<: [{j: a}, {j: b}]}}\n", "key \"j\" already set in map"),
        ("- {action: graphite, labels: {<<: {j: a}, j: b}}\n", "key \"j\" already set in map"),
        // Unknown fields are errors even without a value.
        ("- {bogus: null}\n", "field bogus not found"),
    ] {
        let err = round_trip(data).unwrap_err();
        assert!(err.contains(want), "{data}: {err}");
    }
}
