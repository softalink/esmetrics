//! Its own binary, so that no other test creates the metrics first.

#[test]
fn discovery_metrics_exist_from_startup() {
    assert!(!esm_promscrape::is_dry_run());
    let mut page = String::new();
    esm_runtime::metrics::write_prometheus(&mut page);
    for package in ["consul", "consulagent", "nomad"] {
        for suffix in ["", "_created_total", "_stopped_total"] {
            let want = format!("vm_promscrape_discovery_{package}_service_watchers{suffix} 0\n");
            assert!(page.contains(&want), "missing {want}");
        }
    }
    assert!(page.contains("vm_promscrape_discoveryutil_configmap_entries_count 0\n"));
}
