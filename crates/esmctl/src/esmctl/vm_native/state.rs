//! The state of the migration, which allows resuming it.
use anyhow::{Context, Result};
use esm_runtime::redact;
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::VmNativeProcessor;
use crate::gotime::Time;
use crate::logf;
use crate::migrationstate::{State, Unit, go_json};
use crate::stepper::Range;

/// The flag values which identify a migration. The order of the fields is that of Go, as they are hashed.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NativeStateParams {
    /// The addresses have a hash instead of their credentials, unlike in Go.
    src_addr: String,
    dst_addr: String,
    filter_match: String,
    filter_time_start: String,
    filter_time_end: String,
    step_interval: String,
    filter_time_reverse: bool,
    inter_cluster: bool,
    src_extra_labels: Option<Vec<String>>,
    dst_extra_labels: Option<Vec<String>>,
    /// The hashes of the headers, since headers may contain sensitive info.
    src_headers_hash: String,
    dst_headers_hash: String,
}

/// The first 8 bytes of the hash of `data`.
fn short_hash(data: &str) -> String {
    Sha256::digest(data.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// Identifies an address without showing its credentials, which may select the tenant.
fn addr_id(addr: &str) -> String {
    let shown = redact::url(addr);
    if shown == addr { addr.to_owned() } else { format!("{shown}#{}", short_hash(addr)) }
}

/// Returns the hash of headers or empty string if headers are empty.
fn get_headers_hash(headers: &str) -> String {
    if headers.is_empty() { String::new() } else { short_hash(headers) }
}

/// Returns the unit of work for the request of the metric on the time range.
pub fn new_native_unit(tenant_id: &str, metric_name: &str, range: &Range) -> Unit {
    Unit {
        tenant: tenant_id.to_owned(),
        metric_name: metric_name.to_owned(),
        min_timestamp: range[0].unix_millis(),
        max_timestamp: range[1].unix_millis(),
    }
}

impl VmNativeProcessor {
    fn state_params(&self, start: Time, end: Time) -> NativeStateParams {
        let non_empty = |labels: &[String]| (!labels.is_empty()).then(|| labels.to_vec());
        NativeStateParams {
            src_addr: addr_id(&self.src.addr),
            dst_addr: addr_id(&self.dst.addr),
            filter_match: self.filter.match_.clone(),
            // use already parsed start and end time, because the values of the flags
            // could contain relative values (now, -3h, etc.)
            filter_time_start: start.to_string(),
            filter_time_end: end.to_string(),
            step_interval: self.filter.chunk.clone(),
            filter_time_reverse: self.filter.time_reverse,
            inter_cluster: self.inter_cluster,
            src_extra_labels: non_empty(&self.src.extra_labels),
            dst_extra_labels: non_empty(&self.dst.extra_labels),
            src_headers_hash: get_headers_hash(&self.src_headers),
            dst_headers_hash: get_headers_hash(&self.dst_headers),
        }
    }

    /// Loads the state of the migration, so the interrupted migration can be resumed.
    ///
    /// The name of the file is derived from the params, so a run with changed flags starts a new migration.
    pub fn load_state(&self, start: Time, end: Time) -> Result<State> {
        let params = self.state_params(start, end);
        let name = format!("vmctl-vm-native-{}.state", short_hash(&go_json(&params)?));
        if !self.state_dir.is_empty() {
            std::fs::create_dir_all(&self.state_dir)
                .with_context(|| format!("mkdir {}", self.state_dir))
                .context("cannot create state dir")?;
        }
        let state = State::load(&esm_backup::join(&self.state_dir, &name), &params).context("failed to load state")?;
        match state.done_count() {
            0 => logf!("Migration state is stored at {:?}", state.path()),
            n => logf!("Resuming migration: {n} requests done; state is stored at {:?}", state.path()),
        }
        Ok(state)
    }
}
