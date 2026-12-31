//! `-relabelConfig` with sorting and the InfluxDB naming options.
mod support;

use esm_runtime::clock;
use support::{post, series};

#[test]
fn relabeling() {
    let config = tempfile::NamedTempFile::new().unwrap();
    let rules = "- action: drop\n  source_labels: [env]\n  regex: dropme\n- target_label: added\n  replacement: yes\n";
    std::fs::write(config.path(), rules).unwrap();
    let flag = format!("-relabelConfig={}", config.path().to_str().unwrap());
    let _dir = support::start(&[&flag, "-sortLabels", "-influxSkipSingleField"], Default::default());

    let now = clock::now_millis() / 1000 * 1000;
    let ns = now * 1_000_000;
    let body = format!("one,z=1,a=2 f=1 {ns}\ntwo,env=prod f=2,g=3 {ns}\ntwo,env=dropme f=4 {ns}\n");
    assert_eq!(post("/write?db=d", body).status, 204);
    assert_eq!(
        series(".*").into_keys().collect::<Vec<_>>(),
        ["one,a=2,added=yes,db=d,z=1", "two_f,added=yes,db=d,env=prod", "two_g,added=yes,db=d,env=prod"]
    );

    // Other protocols are relabeled too.
    assert_eq!(post("/api/v1/import/prometheus", format!("p{{env=\"dropme\"}} 1 {now}\n")).status, 204);
    assert!(series("p").is_empty());
    support::stop();
}
