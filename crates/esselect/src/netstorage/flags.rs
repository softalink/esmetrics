//! The flags for the connections to the storage nodes.
use std::time::Duration;

use esm_runtime::flag;
use esm_runtime::flagutil::DictInt;

flag!(pub(super) GLOBAL_REPLICATION_FACTOR: i64, "globalReplicationFactor", 1,
    "How many copies of every ingested sample is available across esstorage groups. \
     esselect continues returning full responses when up to globalReplicationFactor-1 esstorage groups are temporarily unavailable. \
     See https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#vmstorage-groups-at-vmselect . See also -replicationFactor");
flag!(pub(super) REPLICATION_FACTOR: DictInt, "replicationFactor", DictInt::new(1),
    "How many copies of every ingested sample is available across -storageNode nodes. \
     esselect continues returning full responses when up to replicationFactor-1 esstorage nodes are temporarily unavailable. \
     See also -globalReplicationFactor and -search.skipSlowReplicas");
flag!(pub(super) SKIP_SLOW_REPLICAS: bool, "search.skipSlowReplicas", false,
    "Whether to skip -replicationFactor - 1 slowest esstorage nodes during querying. \
     Enabling this setting may improve query speed, but it could also lead to incomplete results if some queried data has less than -replicationFactor \
     copies at esstorage nodes. Consider enabling this setting only if all the queried data contains -replicationFactor copies in the cluster");
flag!(pub(super) VMSTORAGE_DIAL_TIMEOUT: Duration, "vmstorageDialTimeout", Duration::from_secs(3),
    "Timeout for establishing RPC connections from esselect to esstorage. \
     See also -vmstorageUserTimeout");
flag!(pub(super) VMSTORAGE_USER_TIMEOUT: Duration, "vmstorageUserTimeout", Duration::from_secs(3),
    "Network timeout for RPC connections from esselect to esstorage (Linux only). \
     Lower values reduce the maximum query durations when some esstorage nodes become unavailable because of networking issues. \
     Read more about TCP_USER_TIMEOUT at https://blog.cloudflare.com/when-tcp-sockets-refuse-to-die/ . \
     See also -vmstorageDialTimeout");
flag!(pub(super) TENANT_CACHE_EXPIRE_DURATION: Duration, "search.tenantCacheExpireDuration", Duration::from_secs(5 * 60),
    "Expiry duration for caching tenants in memory. A zero value disables caching, causing tenants to be fetched from storage nodes on every query.");
