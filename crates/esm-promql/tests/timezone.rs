//! `timezone_offset` resolves names as Go does with its embedded time zone database.
//!
//! A test binary of its own with a single test, since it changes the environment.

use esm_promql::product::QueryTenants;
use esm_promql::promql::{EvalConfig, exec};
use esm_runtime::querytracer::Tracer;

fn offset(name: &str) -> Result<f64, String> {
    let ec = EvalConfig {
        // 2024-01-01T00:00:00Z
        start: 1_704_067_200_000,
        end: 1_704_067_200_000,
        step: 60_000,
        max_points_per_series: 10_000,
        max_series: 1000,
        round_digits: 100,
        ..EvalConfig::new(QueryTenants::for_tests())
    };
    let q = format!("timezone_offset(\"{name}\")");
    let rv = exec(&Tracer::new(false, format_args!("test")), &ec, &q, false).map_err(|err| format!("{err:#}"))?;
    Ok(rv[0].values[0])
}

fn set_env(key: &str, value: Option<&str>) {
    // SAFETY: the only test of this binary changes the environment while no other thread of
    // it is running.
    unsafe {
        match value {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
    }
}

#[test]
fn timezone_names() {
    set_env("TZ", None);
    // A directory without any zone leaves the system ones and the embedded database.
    set_env("ZONEINFO", Some("/nonexistent"));

    // Legacy aliases, which many systems don't install.
    for (name, seconds) in [
        ("Europe/Kiev", 7200.0),
        ("Asia/Calcutta", 19800.0),
        ("US/Eastern", -18000.0),
        ("US/Pacific", -28800.0),
        ("GB", 0.0),
        ("Japan", 32400.0),
        ("Europe/Berlin", 3600.0),
        ("UTC", 0.0),
    ] {
        assert_eq!(offset(name), Ok(seconds), "{name}");
    }
    let err = offset("Nope/Zone").unwrap_err();
    assert!(err.contains("cannot load timezone \"Nope/Zone\": unknown time zone Nope/Zone"), "{err}");
    let err = offset("../zone").unwrap_err();
    assert!(err.contains("time: invalid location name"), "{err}");
    #[cfg(unix)]
    local_follows_tz();
}

/// Windows doesn't use this variable.
#[cfg(unix)]
fn local_follows_tz() {
    // `Local` follows TZ and falls back to UTC instead of failing.
    for (tz, seconds) in [
        ("", 0.0),
        ("UTC", 0.0),
        (":", 0.0),
        ("Nope/Zone", 0.0),
        (":Nope/Zone", 0.0),
        ("/nonexistent/zone", 0.0),
        ("Japan", 32400.0),
        (":Japan", 32400.0),
        ("Local", 0.0),
    ] {
        set_env("TZ", Some(tz));
        assert_eq!(offset("Local"), Ok(seconds), "TZ={tz:?}");
    }
    // An absolute path names a zone file.
    let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("vm-promql-zone");
    let mut tzif = b"TZif".to_vec();
    tzif.resize(20, 0);
    // No transitions and a single type of one hour east of UTC.
    for count in [0u32, 0, 0, 0, 1, 4] {
        tzif.extend(count.to_be_bytes());
    }
    tzif.extend(3600i32.to_be_bytes());
    tzif.extend([0, 0, b'C', b'E', b'T', 0]);
    std::fs::write(&file, tzif).unwrap();
    let path = file.to_str().unwrap();
    for tz in [path.to_owned(), format!(":{path}")] {
        set_env("TZ", Some(&tz));
        assert_eq!(offset("Local"), Ok(3600.0), "TZ={tz:?}");
    }
    std::fs::remove_file(&file).unwrap();
}
