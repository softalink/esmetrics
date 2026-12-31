//! The storage with its HTTP API, and the flags for them.
use std::sync::Arc;

use anyhow::Result;
use esm_app_select::netstorage::{NetStorage, init_tmp_blocks_dir};
use esm_app_select::prometheus::{StartTime, query_handler};
use esm_fs::fs;
use esm_http::httpserver::{self, Request, ResponseWriter, ServeOptions, errorf};
use esm_promql::cache_reset::{IngestedRow, reset_rollup_result_cache_if_needed};
use esm_promql::promql::rollup_result_cache::{init_rollup_result_cache, stop_rollup_result_cache};
use esm_runtime::querytracer::Tracer;
use esm_runtime::{fatalf, flagutil, panicf};

const MAX_CONCURRENT_REQUESTS: isize = 4;

fn handle(w: &mut ResponseWriter, r: &mut Request) -> bool {
    match r.path() {
        "/prometheus/api/v1/query" => {
            // The storage of the current test.
            let ns = Arc::new(NetStorage::new(esm_app_storage::storage()));
            if let Err(e) = query_handler(&ns, &Tracer::default(), StartTime::now(), w, r) {
                errorf(w, r, &e);
            }
        }
        "/prometheus/api/v1/write" | "/api/v1/write" => {
            esm_app_insert::request_handler(w, r);
        }
        _ => {}
    }
    true
}

/// Must be called before the first use of the flag.
pub(super) fn set_flag(name: &str, value: &str) {
    let Some(flag) = flagutil::all_flags().get(name).copied() else { panicf!("BUG: missing flag -{name}") };
    if let Err(e) = flag.set(value) {
        fatalf!("unable to set {:?} with value {:?}, err: {}", name, value, e);
    }
}

/// The HTTP server with the layers for reading and writing. Every test has its own storage.
pub(super) struct Server {
    listen_addr: String,
    storage_path: String,
}

impl Server {
    /// Starts the server on `port`, or on a random one if it is empty.
    pub fn start(port: &str) -> Server {
        let listen_addr = if port.is_empty() { "127.0.0.1:0".to_owned() } else { format!(":{port}") };
        let options = ServeOptions { disable_builtin_routes: true, ..ServeOptions::default() };
        httpserver::serve(std::slice::from_ref(&listen_addr), httpserver::handler(handle), options);
        let Some(addr) = httpserver::local_addr(&listen_addr) else { fatalf!("cannot start http server") };

        let storage_path = match tempfile::Builder::new().prefix("vmalert-unittest").tempdir() {
            Ok(dir) => dir.keep().to_string_lossy().into_owned(),
            Err(e) => fatalf!("failed to create tmp dir for tests: {}", e),
        };
        let url = format!("http://127.0.0.1:{}", addr.port());
        set_flag("storageDataPath", &storage_path);
        set_flag("search.disableCache", "true");
        // The retention of 100 years allows series since 1970-01-01T00:00:00.
        set_flag("retentionPeriod", "100y");
        set_flag("datasource.url", &format!("{url}/prometheus"));
        set_flag("remoteWrite.url", &url);
        set_flag("notifier.blackhole", "true");

        esm_app_insert::init(esm_app_insert::InitOptions::default());
        let tmp_dir = format!("{storage_path}/tmp");
        fs::must_remove_dir_contents(&tmp_dir);
        init_tmp_blocks_dir(&tmp_dir);
        init_rollup_result_cache(format!("{storage_path}/cache/rollupResult"));
        Server { listen_addr, storage_path }
    }

    /// Runs `f` with an empty storage, which is removed afterwards.
    pub fn with_storage<T>(&self, f: impl FnOnce() -> T) -> T {
        esm_app_storage::init(esm_app_storage::InitOptions {
            vmselect_max_concurrent_requests: MAX_CONCURRENT_REQUESTS,
            reset_cache_if_needed: Arc::new(|timestamp, describe| {
                reset_rollup_result_cache_if_needed(&[Row { timestamp, describe }]);
            }),
            start_vmselect_server: None,
        });
        let result = f();
        esm_app_storage::stop();
        fs::must_remove_dir(&self.storage_path);
        result
    }

    pub fn stop(self) -> Result<()> {
        let result = httpserver::stop(std::slice::from_ref(&self.listen_addr));
        esm_app_insert::stop();
        stop_rollup_result_cache();
        // Stopping the cache creates the directory again.
        self.remove_storage();
        result
    }

    pub fn remove_storage(&self) {
        fs::must_remove_dir(&self.storage_path);
    }
}

/// A sample of an ingested batch, as the rollup result cache wants it.
struct Row<'a> {
    timestamp: i64,
    describe: &'a dyn Fn() -> String,
}

impl IngestedRow for Row<'_> {
    fn timestamp(&self) -> i64 {
        self.timestamp
    }

    fn describe(&self) -> String {
        (self.describe)()
    }
}
