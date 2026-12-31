//! Port of `app/vminsert` of the cluster version: the node which accepts data and distributes it among the `vmstorage` nodes.
//!
//! `esm_storage` is the package `esm-storage-cluster` here, where every series belongs to a tenant. The files of `esm-app-insert` which are
//! equal in both versions are compiled with it. The modules without `#[path]` stand in for the files which differ.
mod clusternative;
mod common;
mod flags;
mod netstorage;
mod node;
mod opentsdbhttp;
mod relabel_reload;
mod routes;

#[path = "../../esm-app-insert/src/csvimport.rs"]
mod csvimport;
#[path = "../../esm-app-insert/src/datadogsketches.rs"]
mod datadogsketches;
#[path = "../../esm-app-insert/src/datadogv1.rs"]
mod datadogv1;
#[path = "../../esm-app-insert/src/datadogv2.rs"]
mod datadogv2;
#[path = "../../esm-app-insert/src/graphite.rs"]
mod graphite;
#[path = "../../esm-app-insert/src/influx.rs"]
mod influx;
#[path = "../../esm-app-insert/src/native.rs"]
mod native;
#[path = "../../esm-app-insert/src/newrelic.rs"]
mod newrelic;
#[path = "../../esm-app-insert/src/opentelemetry.rs"]
mod opentelemetry;
#[path = "../../esm-app-insert/src/opentsdb.rs"]
mod opentsdb;
#[path = "../../esm-app-insert/src/prometheusimport.rs"]
mod prometheusimport;
#[path = "../../esm-app-insert/src/prompb_insert.rs"]
mod prompb_insert;
#[path = "../../esm-app-insert/src/promremotewrite.rs"]
mod promremotewrite;
#[path = "../../esm-app-insert/src/relabel.rs"]
mod relabel;
#[path = "../../esm-app-insert/src/request.rs"]
mod request;
#[path = "../../esm-app-insert/src/responses.rs"]
mod responses;
#[path = "../../esm-app-insert/src/servers.rs"]
mod servers;
#[path = "../../esm-app-insert/src/vmimport.rs"]
mod vmimport;
#[path = "../../esm-app-insert/src/zabbixconnector.rs"]
mod zabbixconnector;

pub use node::{Layers, run};
pub use routes::request_handler;
