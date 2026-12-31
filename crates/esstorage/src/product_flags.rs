//! The flags of `app/vmstorage` which differ from the single-node version or exist only in the cluster version.
use std::time::Duration;

use esm_runtime::flagutil::{ArrayBool, ArrayString};
use esm_runtime::{cgroup, flag};

flag!(pub(crate) STORAGE_DATA_PATH: String, "storageDataPath", "vmstorage-data".to_owned(), "Path to storage data");
flag!(pub(crate) HTTP_LISTEN_ADDRS: ArrayString, "httpListenAddr", ArrayString::default(),
    "Address to listen for incoming http requests. \
     See also -httpListenAddr.useProxyProtocol. \
     Use unix:/path/to/socket to listen on Unix domain socket. Note that -tls and -httpListenAddr.useProxyProtocol cannot be used with Unix sockets");
flag!(pub(crate) USE_PROXY_PROTOCOL: ArrayBool, "httpListenAddr.useProxyProtocol", ArrayBool::default(),
    "Whether to use proxy protocol for connections accepted at the given -httpListenAddr . \
     See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt . \
     With enabled proxy protocol http server cannot serve regular /metrics endpoint. Use -pushmetrics.url for metrics pushing");
flag!(pub(crate) VMINSERT_ADDR: String, "vminsertAddr", ":8400".to_owned(),
    "TCP address to accept connections from esinsert services");
flag!(pub(crate) VMINSERT_CONNS_SHUTDOWN_DURATION: Duration, "storage.vminsertConnsShutdownDuration",
    Duration::from_secs(10),
    "The time needed for gradual closing of esinsert connections during \
     graceful shutdown. Bigger duration reduces spikes in CPU, RAM and disk IO load on the remaining esstorage nodes during rolling restart. \
     Smaller duration reduces the time needed to close all the esinsert connections, thus reducing the time for graceful shutdown. \
     Configured value must always be lower than the graceful shutdown period configured by the orchestration platform (terminationGracePeriodSeconds for Kubernetes). \
     See https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#improving-re-routing-performance-during-restart");
flag!(pub(crate) VMSELECT_ADDR: String, "vmselectAddr", ":8401".to_owned(),
    "TCP address to accept connections from esselect services");
flag!(pub(crate) VMSELECT_MAX_CONCURRENT_REQUESTS: i64, "search.maxConcurrentRequests",
    2 * cgroup::available_cpus() as i64,
    "The maximum number of concurrent esselect requests \
     the esstorage can process at -vmselectAddr. It shouldn't be high, since a single request usually saturates a CPU core, and many concurrently executed requests \
     may require high amounts of memory. See also -search.maxQueueDuration",
    hint = "2*cgroup.AvailableCPUs()");
flag!(pub(crate) VMSELECT_MAX_QUEUE_DURATION: Duration, "search.maxQueueDuration", Duration::from_secs(10),
    "The maximum time the incoming esselect request waits for execution \
     when -search.maxConcurrentRequests limit is reached");
flag!(pub(crate) ENABLE_INGESTION_API: bool, "enableIngestionAPI", false,
    "Whether to enable ingestion APIs on esstorage HTTP listener. \
     Currently enables Prometheus remote write v1 at /insert/<accountID>/prometheus and /insert/<accountID>/prometheus/api/v1/write");
flag!(pub(crate) MAX_LABELS_PER_TIMESERIES: i64, "maxLabelsPerTimeseries", 40,
    "The maximum number of labels per time series to be accepted at ingestion APIs when -enableIngestionAPI is enabled. Series with superfluous labels are ignored. In this case the vm_rows_ignored_total{reason=\"too_many_labels\"} metric at /metrics page is incremented");
flag!(pub(crate) MAX_LABEL_NAME_LEN: i64, "maxLabelNameLen", 256,
    "The maximum length of label name in the accepted time series at ingestion APIs when -enableIngestionAPI is enabled. Series with longer label name are ignored. In this case the vm_rows_ignored_total{reason=\"too_long_label_name\"} metric at /metrics page is incremented. \
     Value must be in range 1..65535.");
flag!(pub(crate) MAX_LABEL_VALUE_LEN: i64, "maxLabelValueLen", 4 * 1024,
    "The maximum length of label values in the accepted time series at ingestion APIs when -enableIngestionAPI is enabled. Series with longer label value are ignored. In this case the vm_rows_ignored_total{reason=\"too_long_label_value\"} metric at /metrics page is incremented. \
     Value must be in range 1..65535.");
flag!(pub(crate) MAX_INGESTION_RATE: i64, "maxIngestionRate", 0,
    "The maximum number of samples esstorage can receive per second via ingestion APIs when -enableIngestionAPI is enabled. \
     Data ingestion is paused when the limit is exceeded. By default there are no limits on samples ingestion rate.");
