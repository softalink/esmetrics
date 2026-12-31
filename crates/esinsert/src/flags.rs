//! The flags of `main.go`, except for those of the ingestion servers.
use std::time::Duration;

use esm_runtime::flag;
use esm_runtime::flagutil::{ArrayBool, ArrayString};

flag!(pub(crate) CLUSTERNATIVE_LISTEN_ADDR: String, "clusternativeListenAddr", String::new(),
    "TCP address to listen for data from other esinsert nodes in multi-level cluster setup. \
     See https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#multi-level-cluster-setup . Usually :8400 should be set to match default esstorage port for esinsert. Disabled work if empty");
flag!(pub(crate) VMINSERT_CONNS_SHUTDOWN_DURATION: Duration, "clusternative.vminsertConnsShutdownDuration",
    Duration::from_secs(25),
    "The time needed for gradual closing of upstream \
     esinsert connections during graceful shutdown. Bigger duration reduces spikes in CPU, RAM and disk IO load on the remaining lower-level clusters \
     during rolling restart. Smaller duration reduces the time needed to close all the upstream esinsert connections, thus reducing the time for graceful shutdown. \
     See https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#improving-re-routing-performance-during-restart");
flag!(pub(crate) HTTP_LISTEN_ADDRS: ArrayString, "httpListenAddr", ArrayString::default(),
    "Address to listen for incoming http requests. \
     See also -httpListenAddr.useProxyProtocol. \
     Use unix:/path/to/socket to listen on Unix domain socket. Note that -tls and -httpListenAddr.useProxyProtocol cannot be used with Unix sockets");
flag!(pub(crate) USE_PROXY_PROTOCOL: ArrayBool, "httpListenAddr.useProxyProtocol", ArrayBool::default(),
    "Whether to use proxy protocol for connections accepted at the given -httpListenAddr . \
     See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt . \
     With enabled proxy protocol http server cannot serve regular /metrics endpoint. Use -pushmetrics.url for metrics pushing");
flag!(pub(crate) STORAGE_NODES: ArrayString, "storageNode", ArrayString::default(),
    "Comma-separated addresses of esstorage nodes; usage: -storageNode=esstorage-host1,...,esstorage-hostN . \
     Enterprise version of VictoriaMetrics supports automatic discovery of esstorage addresses via DNS SRV records. For example, -storageNode=srv+esstorage.addrs . \
     See https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#automatic-vmstorage-discovery");
flag!(pub(crate) MAX_LABELS_PER_TIMESERIES: i64, "maxLabelsPerTimeseries", 40,
    "The maximum number of labels per time series to be accepted. Series with superfluous labels are ignored. In this case the vm_rows_ignored_total{reason=\"too_many_labels\"} metric at /metrics page is incremented");
flag!(pub(crate) MAX_LABEL_NAME_LEN: i64, "maxLabelNameLen", 256,
    "The maximum length of label name in the accepted time series. Series with longer label name are ignored. In this case the vm_rows_ignored_total{reason=\"too_long_label_name\"} metric at /metrics page is incremented. \
     Value must be in range 1..65535.");
flag!(pub(crate) MAX_LABEL_VALUE_LEN: i64, "maxLabelValueLen", 4 * 1024,
    "The maximum length of label values in the accepted time series. Series with longer label value are ignored. In this case the vm_rows_ignored_total{reason=\"too_long_label_value\"} metric at /metrics page is incremented. \
     Value must be in range 1..65535.");
flag!(pub(crate) ENABLE_MULTITENANCY_VIA_HEADERS: bool, "enableMultitenancyViaHeaders", true,
    "Enables multitenancy via HTTP headers. \
     See https://docs.victoriametrics.com/victoriametrics/cluster-victoriametrics/#multitenancy-via-headers");
flag!(pub(crate) RELABEL_CONFIG_CHECK_INTERVAL: Duration, "relabelConfigCheckInterval", Duration::ZERO,
    "Interval for checking for changes in '-relabelConfig' file. \
     By default the checking is disabled. Send SIGHUP signal in order to force config check for changes");
