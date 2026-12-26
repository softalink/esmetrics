//! Logger flags and their application, see `logger.Init`.
use crate::flagutil::{self, is_secret_flag};
use crate::gofmt::Quoted;
use crate::{buildinfo, flag};

use super::{CONFIG, Level, OUTPUT, format_utc_millis};

flag!(LEVEL: String, "loggerLevel", "INFO".into(), "Minimum level of errors to log. Possible values: INFO, WARN, ERROR, FATAL, PANIC");
flag!(FORMAT: String, "loggerFormat", "default".into(), "Format for logs. Possible values: default, json");
flag!(OUTPUT_NAME: String, "loggerOutput", "stderr".into(), "Output for the logs. Supported values: stderr, stdout");
flag!(
    TIMEZONE: String,
    "loggerTimezone",
    "UTC".into(),
    "Timezone to use for timestamps in logs. Timezone must be a valid IANA Time Zone. For example: America/New_York, Europe/Berlin, Etc/GMT+3 or Local"
);
flag!(DISABLE_TIMESTAMPS: bool, "loggerDisableTimestamps", false, "Whether to disable writing timestamps in logs");
flag!(
    MAX_ARG_LEN: usize,
    "loggerMaxArgLen",
    5000,
    "The maximum length of a single logged argument. Longer arguments are replaced with 'arg_start..arg_end', where 'arg_start' and 'arg_end' is prefix and suffix of the arg with the length not exceeding -loggerMaxArgLen / 2"
);
flag!(
    ERRORS_PER_SECOND: u64,
    "loggerErrorsPerSecondLimit",
    0,
    "Per-second limit on the number of ERROR messages. If more than the given number of errors are emitted per second, the remaining errors are suppressed. Zero values disable the rate limit"
);
flag!(
    WARNS_PER_SECOND: u64,
    "loggerWarnsPerSecondLimit",
    0,
    "Per-second limit on the number of WARN messages. If more than the given number of warns are emitted per second, then the remaining warns are suppressed. Zero values disable the rate limit"
);
flag!(
    JSON_FIELDS: String,
    "loggerJSONFields",
    String::new(),
    "Allows renaming fields in JSON formatted logs. Example: \"ts:timestamp,msg:message\" renames \"ts\" to \"timestamp\" and \"msg\" to \"message\". Supported fields: ts, level, caller, msg"
);

/// Initializes the logger from its flags and logs all the set flags. Call after flag parsing.
pub fn init() {
    init_no_log_flags();
    log_all_flags();
}

/// Like [`init`], without logging the flags.
pub fn init_no_log_flags() {
    crate::metrics::init_process_metrics();
    // The logger cannot report its own misconfiguration.
    if let Err(err) = apply_flags() {
        eprintln!("FATAL: {err}");
        std::process::exit(1);
    }
}

fn apply_flags() -> Result<(), String> {
    let fields = parse_json_fields(JSON_FIELDS.get())?;
    let min_level = match LEVEL.get().as_str() {
        "INFO" => Level::Info,
        "WARN" => Level::Warn,
        "ERROR" => Level::Error,
        "FATAL" => Level::Fatal,
        "PANIC" => Level::Panic,
        v => {
            return Err(format!(
                "unsupported `-loggerLevel` value: {v:?}; supported values are: INFO, WARN, ERROR, FATAL, PANIC"
            ));
        }
    };
    let json = match FORMAT.get().as_str() {
        "default" => false,
        "json" => true,
        v => return Err(format!("unsupported `-loggerFormat` value: {v:?}; supported values are: default, json")),
    };
    match OUTPUT_NAME.get().as_str() {
        "stderr" => *OUTPUT.lock() = None,
        "stdout" => *OUTPUT.lock() = Some(Box::new(std::io::stdout())),
        v => return Err(format!("unsupported `loggerOutput` value: {v:?}; supported values are: stderr, stdout")),
    }
    let local_time = set_timezone(TIMEZONE.get())?;
    let mut cfg = CONFIG.write();
    cfg.min_level = min_level;
    cfg.json = json;
    cfg.fields = fields;
    cfg.timestamps = !*DISABLE_TIMESTAMPS.get();
    cfg.local_time = local_time;
    cfg.max_arg_len = *MAX_ARG_LEN.get();
    cfg.errors_per_second = *ERRORS_PER_SECOND.get();
    cfg.warns_per_second = *WARNS_PER_SECOND.get();
    Ok(())
}

fn parse_json_fields(s: &str) -> Result<[String; 4], String> {
    let mut fields: [String; 4] = Default::default();
    for f in s.split(',').filter(|_| !s.is_empty()) {
        let f = f.trim();
        let (name, value) = match f.split_once(':') {
            Some((n, v)) if !v.contains(':') => (n, v),
            _ => return Err(format!("missing ':' delimiter in -loggerJSONFields={s:?} for {f:?} item")),
        };
        let idx = ["ts", "level", "caller", "msg"].iter().position(|&n| n == name).ok_or_else(|| {
            format!("unexpected json field name in -loggerJSONFields={s:?}: {name:?}; supported values: ts, level, caller, msg")
        })?;
        fields[idx] = value.to_owned();
    }
    Ok(fields)
}

/// Makes `name` the process time zone. Returns false for UTC.
fn set_timezone(name: &str) -> Result<bool, String> {
    match name {
        "" | "UTC" => return Ok(false),
        "Local" => {}
        _ => {
            // libc silently falls back to UTC for unknown zones, so check the zone first.
            let path = std::path::Path::new("/usr/share/zoneinfo").join(name);
            if name.starts_with('/') || name.contains("..") || !path.is_file() {
                return Err(format!("cannot load timezone {name:?}: unknown time zone {name}"));
            }
            // SAFETY: called once at startup, before the app starts threads which read the environment.
            unsafe { std::env::set_var("TZ", name) };
        }
    }
    Ok(true)
}

/// `2006-01-02T15:04:05.000Z0700` in UTC or in the process time zone.
pub(super) fn format_timestamp(millis: i64, local_time: bool) -> String {
    if !local_time {
        return format_utc_millis(millis);
    }
    let secs: libc::time_t = millis.div_euclid(1000);
    // SAFETY: tm is a plain C struct, for which all zeroes is a valid value.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the duration of the call.
    if unsafe { libc::localtime_r(&raw const secs, &raw mut tm) }.is_null() {
        return format_utc_millis(millis);
    }
    let offset = tm.tm_gmtoff;
    let mut s = format_utc_millis(millis + offset * 1000);
    if offset != 0 {
        s.pop();
        let sign = if offset < 0 { '-' } else { '+' };
        let minutes = offset.unsigned_abs() / 60;
        s.push_str(&format!("{sign}{:02}{:02}", minutes / 60, minutes % 60));
    }
    s
}

fn log_all_flags() {
    crate::infof!("build version: {}", buildinfo::version());
    crate::infof!("command-line flags");
    for (name, flag) in flagutil::all_flags() {
        if flag.is_set() {
            let value = if is_secret_flag(&name.to_lowercase()) { "secret".to_owned() } else { flag.value_string() };
            crate::infof!("  -{name}={}", Quoted(&value));
        }
    }
}
