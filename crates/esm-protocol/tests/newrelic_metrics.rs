//! Its own binary, to see the metrics of one protocol only.
use esm_protocol::protoparser::newrelic::stream;

#[test]
fn newrelic_has_no_rows_read_counter() {
    let _ = stream::parse(&b"x"[..], "", |_| Ok(()));
    let mut page = String::new();
    esm_runtime::metrics::write_prometheus(&mut page);
    assert!(page.contains("vm_protoparser_read_calls_total{type=\"newrelic\"} 1\n"), "{page}");
    assert!(!page.contains("vm_protoparser_rows_read_total{type=\"newrelic\"}"), "{page}");
}
