//! The metrics of vmauth which don't belong to a user.
use std::sync::{Arc, LazyLock};

use esm_runtime::counter;
use esm_runtime::metrics::{Gauge, Init, Summary, default_set};

counter!(pub(super) CONFIG_RELOAD_REQUESTS, "vmauth_http_requests_total{path=\"/-/reload\"}");
counter!(pub(super) INVALID_AUTH_TOKEN_REQUESTS, "vmauth_http_request_errors_total{reason=\"invalid_auth_token\"}");
counter!(pub(super) MISSING_ROUTE_REQUESTS, "vmauth_http_request_errors_total{reason=\"missing_route\"}");
counter!(pub(super) DENIED_REQUESTS, "vmauth_http_request_errors_total{reason=\"denied_paths\"}");
counter!(pub(super) CLIENT_CANCELED_REQUESTS, "vmauth_http_request_errors_total{reason=\"client_canceled\"}");
counter!(pub(super) REJECT_SLOW_CLIENT_REQUESTS, "vmauth_http_request_errors_total{reason=\"reject_slow_client\"}");
counter!(pub(super) CONCURRENT_REQUESTS_LIMIT_REACHED, "vmauth_concurrent_requests_limit_reached_total");

counter!(pub(super) CONFIG_RELOADS, "vmauth_config_last_reload_total");
counter!(pub(super) CONFIG_RELOAD_ERRORS, "vmauth_config_last_reload_errors_total");
counter!(pub(super) CONFIG_TIMESTAMP, "vmauth_config_last_reload_success_timestamp_seconds");

pub(super) static CONFIG_SUCCESS: LazyLock<Arc<Gauge>> =
    LazyLock::new(|| default_set().new_settable_gauge("vmauth_config_last_reload_successful"));

pub(super) static BUFFER_REQUEST_BODY_DURATION: LazyLock<Arc<Summary>> =
    LazyLock::new(|| default_set().new_summary("vmauth_buffer_request_body_duration_seconds"));

esm_runtime::inventory::submit! { Init(|| {
    LazyLock::force(&CONFIG_SUCCESS);
    LazyLock::force(&BUFFER_REQUEST_BODY_DURATION);
}) }
