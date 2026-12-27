//! Port of `app/vminsert`: ingestion of the single-node binary.
//!
//! [`init`] starts it on the storage opened by `vm_app_storage`, [`request_handler`] serves its
//! HTTP routes and [`stop`] stops it.
pub mod common;
mod csvimport;
mod datadogsketches;
mod datadogv1;
mod datadogv2;
mod flags;
mod graphite;
mod influx;
mod lifecycle;
mod native;
mod newrelic;
mod opentelemetry;
mod opentsdb;
mod opentsdbhttp;
mod prometheusimport;
mod prompb_insert;
pub mod prompush;
mod promremotewrite;
mod promscrape;
mod relabel;
mod relabel_reload;
mod request;
mod request_handler;
mod responses;
mod servers;
mod static_files;
mod vmimport;
mod zabbixconnector;

pub use lifecycle::{InitOptions, StartPromscrape, init, stop};
pub use promscrape::Promscrape;
pub use relabel_reload::check_relabel_config;
pub use request_handler::request_handler;
