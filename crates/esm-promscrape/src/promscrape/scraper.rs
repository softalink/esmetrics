use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::config::Config;
use crate::scraper::ScraperGroup;

#[test]
fn scraper_reload() {
    static GROUPS: AtomicUsize = AtomicUsize::new(0);
    let f = |old_data: &str, new_data: &str, reload_expected: bool| {
        let name = format!("static_configs_{}", GROUPS.fetch_add(1, Ordering::SeqCst));
        let sg = ScraperGroup::new(&name, Arc::new(|_, _| {}), Arc::new(AtomicBool::new(false)));

        let path = "test-scrape.yaml";
        let (mut old, mut new) = (Config::default(), Config::default());
        old.parse_data(old_data.as_bytes(), path).expect("cannot create old config");
        sg.update(&old.get_static_scrape_work());
        let old_changes = sg.changes_count.get();

        new.parse_data(new_data.as_bytes(), path).expect("cannot create new config");
        assert_eq!(new.must_restart(&old), reload_expected, "unexpected reload behaviour");
        sg.update(&new.get_static_scrape_work());
        assert_eq!(sg.changes_count.get() != old_changes, reload_expected, "expected reload behaviour");
        sg.stop();
    };
    let one = "
scrape_configs:
- job_name: node-exporter
  static_configs:
    - targets:
        - localhost:8429";
    f(one, one, false);
    f(
        one,
        "
scrape_configs:
- job_name: node-exporter
  static_configs:
    - targets:
        - localhost:8429
        - localhost:8428",
        true,
    );
    let sized = |size: &str| {
        format!(
            "
scrape_configs:
- job_name: node-exporter
  max_scrape_size: {size}
  static_configs:
    - targets:
        - localhost:8429"
        )
    };
    f(&sized("1KiB"), &sized("2KiB"), true);
}
