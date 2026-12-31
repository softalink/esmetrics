//! The flags of `main.go`.
use esm_runtime::flag;
use esm_runtime::flagutil::Password;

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
