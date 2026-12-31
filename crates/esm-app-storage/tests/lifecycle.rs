//! Opening the storage, using it through the public API and closing it. The flags and the storage
//! are process-wide, so this is the only test of the binary.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use esm_app_storage::{InitOptions, Sample, VMStorageWithTenantID, VmselectServerOptions};
use esm_http::httpserver::{Request, ResponseWriter};
use esm_runtime::querytracer::Tracer;
use esm_runtime::{clock, flagutil, metrics};
use esm_storage::storage::metric_name::marshal_metric_name_raw;
use esm_storage::storage::{MetricBlock, SearchQuery, SearchTagFilter};
use esm_storage::tenant::Tenant;

fn request(method: &str, target: &str) -> (u16, String) {
    let mut w = ResponseWriter::recorder();
    let mut r = Request::new(method, target).unwrap();
    assert!(esm_app_storage::request_handler(&mut w, &mut r), "{target} isn't handled");
    (w.status(), String::from_utf8(w.body().to_vec()).unwrap())
}

fn metrics_page() -> String {
    let mut page = String::new();
    metrics::write_prometheus(&mut page);
    page
}

#[test]
fn lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    flagutil::parse_args([
        format!("-storageDataPath={path}"),
        "-vmselectAddr=127.0.0.1:0".to_owned(),
        "-accountID=1".to_owned(),
        "-projectID=2".to_owned(),
    ])
    .unwrap();

    let oldest = Arc::new(AtomicI64::new(i64::MAX));
    let oldest_seen = Arc::clone(&oldest);
    let server_stopped = Arc::new(AtomicBool::new(false));
    let stopped = Arc::clone(&server_stopped);
    let api: Arc<parking_lot::Mutex<Option<VMStorageWithTenantID>>> = Arc::default();
    let server_api = Arc::clone(&api);
    esm_app_storage::init(InitOptions {
        vmselect_max_concurrent_requests: 4,
        reset_cache_if_needed: Arc::new(move |timestamp, describe| {
            assert!(describe().starts_with(r#"cpu_system{host="a"} (Timestamp="#), "{}", describe());
            oldest_seen.fetch_min(timestamp, Ordering::Relaxed);
        }),
        start_vmselect_server: Some(Box::new(move |opts: VmselectServerOptions| {
            assert_eq!(opts.addr, "127.0.0.1:0");
            assert!(!opts.disable_response_compression);
            *server_api.lock() = Some(opts.api);
            Ok(Box::new(move || {
                // The storage must still be usable while the server is being stopped.
                server_api.lock().take();
                assert!(!esm_app_storage::storage().is_read_only());
                stopped.store(true, Ordering::Relaxed);
            }))
        })),
    });
    let vms = esm_app_storage::storage();

    // Ingest with shared labels.
    // Yesterday noon: the current series are registered for the next day too between 23:00 and 24:00 UTC, and both days
    // are included in the number of series, as in Go.
    const DAY_MS: i64 = 24 * 3600 * 1000;
    let now = (clock::now_millis() / DAY_MS - 1) * DAY_MS + DAY_MS / 2;
    let mut labels = Vec::new();
    marshal_metric_name_raw(&mut labels, Tenant {}, [(&b"host"[..], &b"a"[..])]);
    let sample = |metric_group, timestamp| Sample { metric_group, timestamp, value: 1.0 };
    let mut inserter = vms.rows_inserter().unwrap();
    inserter.add(&labels, &[sample(b"cpu_user", now), sample(b"cpu_system", now - 10)]);
    inserter.add(&labels, &[]);
    // The callback is called once for the whole batch.
    assert_eq!(oldest.load(Ordering::Relaxed), i64::MAX);
    drop(inserter);
    assert_eq!(oldest.load(Ordering::Relaxed), now - 10);

    assert_eq!(request("POST", "/internal/force_flush"), (200, String::new()));

    // Search through the guard, which can turn into a hold.
    let ctx = || Ok(());
    let qt = Tracer::new(false, format_args!(""));
    let filter = SearchTagFilter { value: b"cpu_.*".to_vec(), is_regexp: true, ..Default::default() };
    let mut sq = SearchQuery::new(Tenant {}, now - 1000, now + 1000, vec![vec![filter]], 0);
    let mut sr = vms.get_search(&ctx, &qt, &sq).unwrap();
    assert_eq!(sr.series_count(), 2);
    let mut block_refs = Vec::new();
    while sr.next_metric_block(&ctx).unwrap() {
        block_refs.push(sr.block_ref().unwrap().clone());
    }
    assert_eq!(block_refs.len(), 2);
    let hold = sr.into_hold();
    let mut block = Default::default();
    block_refs.iter().for_each(|br| br.must_read_block(&mut block));
    drop((block_refs, hold));

    assert_eq!(vms.label_names(&ctx, &qt, &sq, 0).unwrap().len(), 2);
    assert_eq!(vms.label_values(&ctx, &qt, &sq, b"host", 0).unwrap(), [b"a".to_vec()]);
    assert_eq!(vms.series_count(&ctx, Tenant {}).unwrap(), 2);

    // The API of the cluster prepends the tenant and serves only it.
    let api = api.lock().clone().unwrap();
    assert!(api.search_metric_names(&ctx, &qt, &sq).unwrap().is_empty());
    let mut buf = Vec::new();
    assert!(!api.init_search(&ctx, &qt, &sq).unwrap().next_block(&ctx, &mut buf).unwrap());
    (sq.account_id, sq.project_id) = (1, 2);
    let tenant = [0, 0, 0, 1, 0, 0, 0, 2];
    let names = api.search_metric_names(&ctx, &qt, &sq).unwrap();
    assert!(names.len() == 2 && names.iter().all(|n| n.starts_with(&tenant)), "{names:?}");
    let mut bi = api.init_search(&ctx, &qt, &sq).unwrap();
    let mut blocks = 0;
    while bi.next_block(&ctx, &mut buf).unwrap() {
        // The name and its size include the tenant.
        let (name, n) = esm_encoding::encoding::unmarshal_bytes(&buf).unwrap();
        assert!(name.starts_with(&tenant) && buf[n..].starts_with(&tenant));
        let mut unprefixed = Vec::new();
        esm_encoding::encoding::marshal_bytes(&mut unprefixed, &name[8..]);
        unprefixed.extend_from_slice(&buf[n + 8..]);
        let mut mb = MetricBlock::default();
        assert!(mb.unmarshal(&unprefixed).unwrap().is_empty());
        blocks += 1;
    }
    assert_eq!(blocks, 2);
    drop(bi);
    assert_eq!(api.tenants(sq.time_range()), ["1:2"]);
    drop(api);

    // Snapshots.
    let (status, body) = request("POST", "/api/v1/admin/tsdb/snapshot");
    assert!(status == 200 && body.starts_with(r#"{"status":"success","data":{"name":""#), "{body}");
    let (status, body) = request("POST", "/snapshot/create");
    let name = body.strip_prefix(r#"{"status":"ok","snapshot":""#).and_then(|s| s.strip_suffix(r#""}"#));
    let name = name.unwrap_or_else(|| panic!("unexpected response {status}: {body}"));
    let (_, body) = request("GET", "/snapshot/list");
    assert!(body.contains(&format!("\n\"{name}\"\n]}}")), "{body}");
    let delete = format!("/snapshot/delete?snapshot={name}");
    assert_eq!(request("POST", &delete), (200, r#"{"status":"ok"}"#.to_owned()));
    let want = format!(r#"{{"status":"error","msg":"cannot find snapshot \"{name}\""}}"#);
    assert_eq!(request("POST", &delete), (500, want));
    assert_eq!(request("POST", "/snapshot/delete_all"), (200, r#"{"status":"ok"}"#.to_owned()));
    assert_eq!(request("GET", "/snapshot/list"), (200, r#"{"status":"ok","snapshots":[]}"#.to_owned()));
    assert_eq!(request("GET", "/snapshot/create").0, 405);
    let mut w = ResponseWriter::recorder();
    assert!(!esm_app_storage::request_handler(&mut w, &mut Request::new("GET", "/snapshot/x").unwrap()));
    assert!(!esm_app_storage::request_handler(&mut w, &mut Request::new("GET", "/api/v1/query").unwrap()));

    let page = metrics_page();
    for line in [
        "vm_rows_added_to_storage_total 2".to_owned(),
        "vm_new_timeseries_created_total 2".to_owned(),
        "vm_search_max_unique_timeseries ".to_owned(),
        format!("vm_storage_is_read_only{{path={path:?}}} 0"),
    ] {
        assert!(page.contains(&line), "missing {line:?} in\n{page}");
    }

    drop(vms);
    esm_app_storage::stop();
    assert!(server_stopped.load(Ordering::Relaxed));
    assert!(!metrics_page().contains("vm_rows_added_to_storage_total"));
}
