//! `main.go`: opening and closing the storage.
use std::sync::Arc;

use esm_fs::fs;
use esm_runtime::metrics::{self, Set};
use esm_runtime::{clock, fatalf, infof, panicf};
use parking_lot::{Mutex, RwLock};

use crate::esstorage::VMStorage;
use crate::flags::{data_path, rpc_disable_compression, vmselect_addr};
use crate::open::{elapsed_secs, open_storage};
use crate::with_tenant_id::VMStorageWithTenantID;
use crate::write::ResetCacheFn;

/// What the server for `-vmselectAddr` needs.
pub struct VmselectServerOptions {
    /// The value of `-vmselectAddr`.
    pub addr: String,
    /// The API to serve.
    pub api: VMStorageWithTenantID,
    /// The value of `-rpc.disableCompression`.
    pub disable_response_compression: bool,
}

/// Stops the server. It mustn't use the API after the return.
pub type StopVmselectServer = Box<dyn FnOnce() + Send>;

/// Starts the server of `lib/vmselectapi`, which is owned by the select layer.
pub type StartVmselectServer = Box<dyn FnOnce(VmselectServerOptions) -> anyhow::Result<StopVmselectServer>>;

/// The arguments of [`init`].
pub struct InitOptions {
    /// `-search.maxConcurrentRequests`.
    pub vmselect_max_concurrent_requests: isize,
    pub reset_cache_if_needed: ResetCacheFn,
    /// Required if `-vmselectAddr` is set.
    pub start_vmselect_server: Option<StartVmselectServer>,
}

struct Instance {
    vms: Arc<VMStorage>,
    metrics: Arc<Set>,
}

static INSTANCE: RwLock<Option<Instance>> = RwLock::new(None);
static VMSELECT_SERVER: Mutex<Option<StopVmselectServer>> = Mutex::new(None);

/// The storage opened by [`init`]. Calls of its methods after [`stop`] block forever.
pub fn storage() -> Arc<VMStorage> {
    match &*INSTANCE.read() {
        Some(instance) => Arc::clone(&instance.vms),
        None => panicf!("BUG: the storage isn't initialized"),
    }
}

/// Makes the recently added data visible to search. It is for debugging and tests only.
pub fn debug_flush() {
    storage().debug_flush();
}

/// Opens the storage at `-storageDataPath`, and starts the server for `-vmselectAddr`.
pub fn init(opts: InitOptions) {
    let (vms, set) =
        open_storage(|s| VMStorage::new(s, opts.vmselect_max_concurrent_requests, opts.reset_cache_if_needed));

    let addr = vmselect_addr();
    if !addr.is_empty() {
        let server = match opts.start_vmselect_server {
            Some(start_server) => start_server(VmselectServerOptions {
                addr: addr.to_owned(),
                api: VMStorageWithTenantID::new(Arc::clone(&vms)),
                disable_response_compression: rpc_disable_compression(),
            }),
            None => Err(anyhow::anyhow!("this binary has no vmselect server")),
        };
        match server {
            Ok(stop_server) => *VMSELECT_SERVER.lock() = Some(stop_server),
            Err(e) => fatalf!("cannot create a server with -vmselectAddr={}: {:#}", addr, e),
        }
    }

    *INSTANCE.write() = Some(Instance { vms, metrics: set });
}

/// Closes the storage opened by [`init`].
pub fn stop() {
    let (vms, set) = match &*INSTANCE.read() {
        Some(instance) => (Arc::clone(&instance.vms), Arc::clone(&instance.metrics)),
        None => panicf!("BUG: the storage isn't initialized"),
    };
    // Deregister storage metrics.
    metrics::unregister_set(&set, true);

    infof!("gracefully closing the storage at {}", data_path());
    let start = clock::monotonic_nanos();

    let stop_server = VMSELECT_SERVER.lock().take();
    if let Some(stop_server) = stop_server {
        stop_server();
    }
    vms.stop();
    infof!("successfully closed the storage in {:.3} seconds", elapsed_secs(start));

    fs::must_stop_dir_remover();
    infof!("the vmstorage has been stopped");
}
