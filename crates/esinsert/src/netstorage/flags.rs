//! The flags of `netstorage.go`.
use std::time::Duration;

use esm_runtime::flag;

flag!(pub(super) DISABLE_COMPRESSION: bool, "rpc.disableCompression", false,
    "Flag is deprecated and kept for backward compatibility, esinsert performs per block compression instead of streaming compression on RPC connection");
flag!(pub(super) RPC_COMPRESS_LEVEL: i64, "rpc.compressLevel", 1,
    "The compression level for the internal protocol between esinsert and esstorage. \
     Higher values reduce network traffic at the cost of higher CPU usage. Negative values reduce CPU usage at the cost of increased network traffic.");
flag!(pub(super) REPLICATION_FACTOR: i64, "replicationFactor", 1,
    "Replication factor for the ingested data, i.e. how many copies to make among distinct -storageNode instances. \
     Note that esselect must run with -dedup.minScrapeInterval=1ms for data de-duplication when replicationFactor is greater than 1. \
     Higher values for -dedup.minScrapeInterval at esselect is OK");
flag!(pub(super) DISABLE_REROUTING: bool, "disableRerouting", false,
    "Whether to disable re-routing when some of esstorage nodes accept incoming data at slower speed compared to other storage nodes. Disabled re-routing limits the ingestion rate by the slowest esstorage node. On the other side, disabled re-routing minimizes the number of active time series in the cluster during rolling restarts and during spikes in series churn rate. See also -disableReroutingOnUnavailable and -dropSamplesOnOverload");
flag!(pub(super) DROP_SAMPLES_ON_OVERLOAD: bool, "dropSamplesOnOverload", false,
    "Whether to drop incoming samples if the destination esstorage node is overloaded and/or unavailable. This prioritizes cluster availability over consistency, e.g. the cluster continues accepting all the ingested samples, but some of them may be dropped if esstorage nodes are temporarily unavailable and/or overloaded. The drop of samples happens before the replication, so it's not recommended to use this flag with -replicationFactor enabled.");
flag!(pub(super) VMSTORAGE_DIAL_TIMEOUT: Duration, "vmstorageDialTimeout", Duration::from_secs(3),
    "Timeout for establishing RPC connections from esinsert to esstorage. \
     See also -vmstorageUserTimeout");
flag!(pub(super) VMSTORAGE_USER_TIMEOUT: Duration, "vmstorageUserTimeout", Duration::from_secs(3),
    "Network timeout for RPC connections from esinsert to esstorage (Linux only). \
     Lower values speed up re-rerouting recovery when some of esstorage nodes become unavailable because of networking issues. \
     Read more about TCP_USER_TIMEOUT at https://blog.cloudflare.com/when-tcp-sockets-refuse-to-die/ . \
     See also -vmstorageDialTimeout");
flag!(pub(super) DISABLE_REROUTING_ON_UNAVAILABLE: bool, "disableReroutingOnUnavailable", false,
    "Whether to disable re-routing when some of esstorage nodes are unavailable. \
     Disabled re-routing stops ingestion when some storage nodes are unavailable. \
     On the other side, disabled re-routing minimizes the number of active time series in the cluster \
     during rolling restarts and during spikes in series churn rate. \
     See also -disableRerouting");

/// The compression level for blocks sent to `vmstorage`.
pub(super) fn compress_level() -> i32 {
    let level = *RPC_COMPRESS_LEVEL.get();
    i32::try_from(level).unwrap_or(if level < 0 { i32::MIN } else { i32::MAX })
}
