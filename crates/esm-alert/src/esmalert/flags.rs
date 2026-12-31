//! The flags of `app/vmalert`.
use std::time::Duration;

use esm_runtime::flagutil::{ArrayBool, ArrayString, Password};

use crate::flags::flag_var;

flag_var!(pub(super) RULE_PATH: ArrayString, "rule", ArrayString::default(),
    "Path to the files or http url with alerting and/or recording rules in YAML format.\nSupports hierarchical patterns and regexpes.\nExamples:\n -rule=\"/path/to/file\". Path to a single file with alerting rules.\n -rule=\"http://<some-server-addr>/path/to/rules\". HTTP URL to a page with alerting rules.\n -rule=\"dir/*.yaml\" -rule=\"/*.yaml\" -rule=\"gcs://esmalert-rules/tenant_%{TENANT_ID}/prod\". \n -rule=\"dir/**/*.yaml\". Includes all the .yaml files in \"dir\" subfolders recursively.\nRule files support YAML multi-document. Files may contain %{ENV_VAR} placeholders, which are substituted by the corresponding env vars.\n\nEnterprise version of vmalert supports S3 and GCS paths to rules.\nFor example: gs://bucket/path/to/rules, s3://bucket/path/to/rules\nS3 and GCS paths support only matching by prefix, e.g. s3://bucket/dir/rule_ matches\nall files with prefix rule_ in folder dir.\nSee https://docs.victoriametrics.com/victoriametrics/vmalert/#reading-rules-from-object-storage\n");
flag_var!(pub(super) RULE_TEMPLATES_PATH: ArrayString, "rule.templates", ArrayString::default(),
    "Path or glob pattern to location with go template definitions for rules annotations templating. Flag can be specified multiple times.\nExamples:\n -rule.templates=\"/path/to/file\". Path to a single file with go templates\n -rule.templates=\"dir/*.tpl\" -rule.templates=\"/*.tpl\". Relative path to all .tpl files in \"dir\" folder,\nabsolute path to all .tpl files in root.\n -rule.templates=\"dir/**/*.tpl\". Includes all the .tpl files in \"dir\" subfolders recursively.\n");
flag_var!(pub(super) CONFIG_CHECK_INTERVAL: Duration, "configCheckInterval", Duration::ZERO,
    "Interval for checking for changes in '-rule', '-rule.templates' and '-notifier.config' files. By default, the checking is disabled. Send SIGHUP signal in order to force config check for changes.");
flag_var!(pub(super) HTTP_LISTEN_ADDRS: ArrayString, "httpListenAddr", ArrayString::default(),
    "Address to listen for incoming http requests. Use unix:/path/to/socket to listen on Unix domain socket. Note that -tls and -httpListenAddr.useProxyProtocol cannot be used with Unix sockets");
flag_var!(pub(super) USE_PROXY_PROTOCOL: ArrayBool, "httpListenAddr.useProxyProtocol", ArrayBool::default(),
    "Whether to use proxy protocol for connections accepted at the corresponding -httpListenAddr . See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt . With enabled proxy protocol http server cannot serve regular /metrics endpoint. Use -pushmetrics.url for metrics pushing");
flag_var!(pub(super) EVALUATION_INTERVAL: Duration, "evaluationInterval", Duration::from_secs(60),
    "How often to evaluate the rules");
flag_var!(pub(super) VALIDATE_TEMPLATES: bool, "rule.validateTemplates", true,
    "Whether to validate annotation and label templates. This flag is ignored with -dryRun");
flag_var!(pub(super) VALIDATE_EXPRESSIONS: bool, "rule.validateExpressions", true,
    "Whether to validate rules expressions for different types. This flag is ignored with -dryRun");
flag_var!(pub(super) EXTERNAL_URL: String, "external.url", String::new(),
    "External URL is used as alert's source for sent alerts to the notifier. By default, hostname is used as address.");
flag_var!(pub(super) EXTERNAL_ALERT_SOURCE: String, "external.alert.source", String::new(),
    "External Alert Source allows to override the Source link for alerts sent to AlertManager for cases where you want to build a custom link to Grafana, Prometheus or any other service. Supports templating - see https://docs.victoriametrics.com/victoriametrics/vmalert/#templating . For example, link to Grafana: -external.alert.source='explore?orgId=1&left={\"datasource\":\"VictoriaMetrics\",\"queries\":[{\"expr\":{{.Expr|jsonEscape|queryEscape}},\"refId\":\"A\"}],\"range\":{\"from\":\"now-1h\",\"to\":\"now\"}}'. Link to VMUI: -external.alert.source='vmui/#/?g0.expr={{.Expr|queryEscape}}'. If empty 'vmalert/alert?group_id={{.GroupID}}&alert_id={{.AlertID}}' is used.");
flag_var!(pub(super) EXTERNAL_LABELS: ArrayString, "external.label", ArrayString::default(),
    "Optional label in the form 'Name=value' to add to all generated recording rules and alerts. In case of conflicts, original labels are kept with prefix 'exported_'.");
flag_var!(pub(super) DRY_RUN: bool, "dryRun", false,
    "Whether to check only config files without running esmalert. The files passed via -rule are validated, including rule expressions and annotation/label templates. The -rule flag must be specified.");
flag_var!(pub(super) REPLAY_FROM: String, "replay.timeFrom", String::new(),
    "The time filter in RFC3339 format to start the replay from. E.g. '2020-01-01T20:07:00Z'");
flag_var!(pub(super) REPLAY_TO: String, "replay.timeTo", String::new(),
    "The time filter in RFC3339 format to finish the replay by. E.g. '2020-01-01T20:07:00Z'. By default, is set to the current time.");
flag_var!(pub(super) REPLAY_RULES_DELAY: Duration, "replay.rulesDelay", Duration::from_secs(1),
    "Delay before evaluating the next rule within the group. Is important for chained rules. Keep it equal or bigger than -remoteWrite.flushInterval. When set to >0, replay ignores group's concurrency setting.");
flag_var!(pub(super) REPLAY_MAX_DATAPOINTS: i64, "replay.maxDatapointsPerQuery", 1000,
    "Max number of data points expected in one request. It affects the max time range for every '/query_range' request during the replay. The higher the value, the less requests will be made during replay.");
flag_var!(pub(super) REPLAY_RULE_RETRY_ATTEMPTS: i64, "replay.ruleRetryAttempts", 5,
    "Defines how many retries to make before giving up on rule if request for it returns a retriable error.");
flag_var!(pub(super) DISABLE_PROGRESS_BAR: bool, "replay.disableProgressBar", false,
    "Whether to disable rendering progress bars during the replay. Progress bar rendering might be verbose or break the logs parsing, so it is recommended to be disabled when not used in interactive mode.");
flag_var!(pub(super) RULE_EVALUATION_CONCURRENCY: i64, "replay.ruleEvaluationConcurrency", 1,
    "The maximum number of concurrent '/query_range' requests when replay recording rule or alerting rule with for=0. Increasing this value when replaying for a long time, since each request is limited by -replay.maxDatapointsPerQuery.");
flag_var!(pub(super) CONTINUE_WITH_EXECUTION_ERR: bool, "replay.continueWithExecutionErr", false,
    "Whether to continue replaying other rules if a rule execution fails with a 400 or 422 response code, which can happen due to an expression syntax error or a resource limit being hit.");
flag_var!(pub(super) RELOAD_AUTH_KEY: Password, "reloadAuthKey", Password::new("reloadAuthKey"),
    "Auth key for /-/reload http endpoint. It must be passed via authKey query arg. It overrides -httpAuth.*");
