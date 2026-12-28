//! Port of `app/vminsert` of the cluster version: the node which accepts data and distributes it among the `vmstorage` nodes.
//!
//! `vm_storage` is the package `vm-storage-cluster` here, where every series belongs to a tenant. The files of `vm-app-insert` which are
//! equal in both versions are compiled with it. The modules without `#[path]` stand in for the files which differ.
mod clusternative;
mod common;
mod flags;
mod netstorage;
mod node;
mod opentsdbhttp;
mod relabel_reload;
mod routes;

#[path = "../../vm-app-insert/src/csvimport.rs"]
mod csvimport;
#[path = "../../vm-app-insert/src/datadogsketches.rs"]
mod datadogsketches;
#[path = "../../vm-app-insert/src/datadogv1.rs"]
mod datadogv1;
#[path = "../../vm-app-insert/src/datadogv2.rs"]
mod datadogv2;
#[path = "../../vm-app-insert/src/graphite.rs"]
mod graphite;
#[path = "../../vm-app-insert/src/influx.rs"]
mod influx;
#[path = "../../vm-app-insert/src/native.rs"]
mod native;
#[path = "../../vm-app-insert/src/newrelic.rs"]
mod newrelic;
#[path = "../../vm-app-insert/src/opentelemetry.rs"]
mod opentelemetry;
#[path = "../../vm-app-insert/src/opentsdb.rs"]
mod opentsdb;
#[path = "../../vm-app-insert/src/prometheusimport.rs"]
mod prometheusimport;
#[path = "../../vm-app-insert/src/prompb_insert.rs"]
mod prompb_insert;
#[path = "../../vm-app-insert/src/promremotewrite.rs"]
mod promremotewrite;
#[path = "../../vm-app-insert/src/relabel.rs"]
mod relabel;
#[path = "../../vm-app-insert/src/request.rs"]
mod request;
#[path = "../../vm-app-insert/src/responses.rs"]
mod responses;
#[path = "../../vm-app-insert/src/servers.rs"]
mod servers;
#[path = "../../vm-app-insert/src/vmimport.rs"]
mod vmimport;
#[path = "../../vm-app-insert/src/zabbixconnector.rs"]
mod zabbixconnector;

pub use node::{Layers, run};
pub use routes::request_handler;
