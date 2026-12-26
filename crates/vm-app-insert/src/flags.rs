//! The flags of `main.go`.
use vm_runtime::flag;
use vm_runtime::flagutil::Password;

flag!(pub GRAPHITE_LISTEN_ADDR: String, "graphiteListenAddr", String::new(),
    "TCP and UDP address to listen for Graphite plaintext data. Usually :2003 must be set. Doesn't work if empty. \
     See also -graphiteListenAddr.useProxyProtocol");
flag!(pub GRAPHITE_USE_PROXY_PROTOCOL: bool, "graphiteListenAddr.useProxyProtocol", false,
    "Whether to use proxy protocol for connections accepted at -graphiteListenAddr . \
     See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt");
flag!(pub INFLUX_LISTEN_ADDR: String, "influxListenAddr", String::new(),
    "TCP and UDP address to listen for InfluxDB line protocol data. Usually :8089 must be set. Doesn't work if empty. \
     This flag isn't needed when ingesting data over HTTP - just send it to http://<victoriametrics>:8428/write . \
     See also -influxListenAddr.useProxyProtocol");
flag!(pub INFLUX_USE_PROXY_PROTOCOL: bool, "influxListenAddr.useProxyProtocol", false,
    "Whether to use proxy protocol for connections accepted at -influxListenAddr . \
     See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt");
flag!(pub OPENTSDB_LISTEN_ADDR: String, "opentsdbListenAddr", String::new(),
    "TCP and UDP address to listen for OpenTSDB metrics. \
     Telnet put messages and HTTP /api/put messages are simultaneously served on TCP port. \
     Usually :4242 must be set. Doesn't work if empty. \
     See also -opentsdbListenAddr.useProxyProtocol");
flag!(pub OPENTSDB_USE_PROXY_PROTOCOL: bool, "opentsdbListenAddr.useProxyProtocol", false,
    "Whether to use proxy protocol for connections accepted at -opentsdbListenAddr . \
     See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt");
flag!(pub OPENTSDB_HTTP_LISTEN_ADDR: String, "opentsdbHTTPListenAddr", String::new(),
    "TCP address to listen for OpenTSDB HTTP put requests. Usually :4242 must be set. Doesn't work if empty. \
     See also -opentsdbHTTPListenAddr.useProxyProtocol");
flag!(pub OPENTSDB_HTTP_USE_PROXY_PROTOCOL: bool, "opentsdbHTTPListenAddr.useProxyProtocol", false,
    "Whether to use proxy protocol for connections accepted \
     at -opentsdbHTTPListenAddr . See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt");
flag!(pub CONFIG_AUTH_KEY: Password, "configAuthKey", Password::new("configAuthKey"),
    "Authorization key for accessing /config page. It must be passed via authKey query arg. It overrides -httpAuth.*");
flag!(pub RELOAD_AUTH_KEY: Password, "reloadAuthKey", Password::new("reloadAuthKey"),
    "Auth key for /-/reload http endpoint. It must be passed via authKey query arg. It overrides httpAuth.* settings.");
flag!(pub MAX_LABELS_PER_TIMESERIES: i64, "maxLabelsPerTimeseries", 40,
    "The maximum number of labels per time series to be accepted. Series with superfluous labels are ignored. In this case the vm_rows_ignored_total{reason=\"too_many_labels\"} metric at /metrics page is incremented.");
flag!(pub MAX_LABEL_NAME_LEN: i64, "maxLabelNameLen", 256,
    "The maximum length of label name in the accepted time series. Series with longer label name are ignored. In this case the vm_rows_ignored_total{reason=\"too_long_label_name\"} metric at /metrics page is incremented. \
     Value must be in range 1..65535.");
flag!(pub MAX_LABEL_VALUE_LEN: i64, "maxLabelValueLen", 4 * 1024,
    "The maximum length of label values in the accepted time series. Series with longer label value are ignored. In this case the vm_rows_ignored_total{reason=\"too_long_label_value\"} metric at /metrics page is incremented. \
     Value must be in range 1..65535.");
