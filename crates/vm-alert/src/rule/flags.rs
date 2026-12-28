//! The flags of `app/vmalert/rule`.
use std::time::Duration;

use crate::flags::flag_var;

flag_var!(pub(super) RULE_RESULTS_LIMIT: i64, "rule.resultsLimit", 0,
    "Limits the number of alerts or recording results a single rule can produce. Can be overridden by the limit option under group if specified. If exceeded, the rule will be marked with an error and all its results will be discarded. 0 means no limit.");
flag_var!(pub(super) RULE_UPDATE_ENTRIES_LIMIT: i64, "rule.updateEntriesLimit", 20,
    "Defines the max number of rule's state updates stored in-memory. Rule's updates are available on rule's Details page and are used for debugging purposes. The number of stored updates can be overridden per rule via update_entries_limit param.");
flag_var!(pub(super) RESEND_DELAY: Duration, "rule.resendDelay", Duration::ZERO,
    "Minimum amount of time to wait before resending an alert to notifier.");
flag_var!(pub(super) MAX_RESOLVE_DURATION: Duration, "rule.maxResolveDuration", Duration::ZERO,
    "Limits the maximum duration for automatic alert expiration, which by default is 4 times evaluationInterval of the parent group");
flag_var!(pub(super) EVAL_DELAY: Duration, "rule.evalDelay", Duration::from_secs(30),
    "Adjustment of the 'time' parameter for rule evaluation requests to compensate intentional data delay from the datasource. Normally, should be equal to '-search.latencyOffset' (cmd-line flag configured for VictoriaMetrics single-node or vmselect). This doesn't apply to groups with eval_offset specified.");
flag_var!(pub(super) DISABLE_ALERT_GROUP_LABEL: bool, "disableAlertgroupLabel", false,
    "Whether to disable adding group's Name as label to generated alerts and time series.");
flag_var!(pub(super) REMOTE_READ_LOOK_BACK: Duration, "remoteRead.lookback", Duration::from_secs(3600),
    "Lookback defines how far to look into past for alerts timeseries. For example, if lookback=1h then range from now() to now()-1h will be scanned.");
flag_var!(pub(super) MAX_START_DELAY: Duration, "group.maxStartDelay", Duration::from_secs(300),
    "Defines the max delay before starting the group evaluation. Group's start is artificially delayed for random duration on interval [0..min(--group.maxStartDelay, group.interval)]. This helps smoothing out the load on the configured datasource, so evaluations aren't executed too close to each other.");
flag_var!(pub(super) RULE_STRIP_FILE_PATH: bool, "rule.stripFilePath", false,
    "Whether to strip rule file paths in logs and all API responses, including /metrics. For example, file path '/path/to/tenant_id/rules.yml' will be stripped to 'groupHashID/rules.yml'. This flag may be useful for hiding sensitive information in file paths, such as S3 bucket details.");
