//! The `vm_access` claim.
use anyhow::{Context, Result, anyhow, bail};
use esm_util::fastjson::Value;

/// The claim which grants access to VictoriaMetrics and VictoriaLogs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VmAccessClaim {
    pub metrics_extra_filters: Vec<String>,
    pub metrics_extra_labels: Vec<String>,
    pub logs_extra_filters: Vec<String>,
    pub logs_extra_stream_filters: Vec<String>,
    pub metrics_account_id: u32,
    pub metrics_project_id: u32,
    pub logs_account_id: u32,
    pub logs_project_id: u32,

    // The fields below are deprecated and retained only for compatibility with vmgateway.
    /// Filters applied to each query.
    pub extra_filters: Vec<String>,
    pub tenant: TenantId,
    /// 1 = read, 2 = write, 3 = read and write; 0 = not configured, which allows both.
    pub mode: i64,
    /// `extra_labels` as `key=value`.
    pub labels: Vec<String>,
}

/// A tenant of the cluster version.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TenantId {
    pub project_id: i32,
    pub account_id: i32,
}

impl std::fmt::Display for TenantId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.account_id, self.project_id)
    }
}

fn text(s: &[u8]) -> String {
    String::from_utf8_lossy(s).into_owned()
}

fn uint32(v: &Value, key: &str) -> Result<u32> {
    let Some(v) = v.get(key) else { return Ok(0) };
    let n = v.uint64().with_context(|| format!("unexpected non-uint32 value for key={key:?}"))?;
    u32::try_from(n).map_err(|_| anyhow!("value cannot exceed uint32 for key={key:?}"))
}

fn int32(v: &Value, key: &str) -> Result<i32> {
    let Some(v) = v.get(key) else { return Ok(0) };
    let n = v.int64().with_context(|| format!("unexpected non-int32 value for key={key:?}"))?;
    i32::try_from(n).map_err(|_| anyhow!("value cannot exceed int32 for key={key:?}"))
}

fn string_list(v: &Value, key: &str) -> Result<Vec<String>> {
    let Some(v) = v.get(key) else { return Ok(Vec::new()) };
    let Ok(items) = v.array() else {
        bail!("unexpected type for key={key:?}, got: {}, want: array string", v.type_name());
    };
    let string = |v: &Value| {
        v.string_bytes().map(text).with_context(|| format!("unexpected non string array[] type for key={key:?}"))
    };
    items.iter().map(string).collect()
}

/// The deprecated `extra_labels`.
fn labels(v: &Value) -> Result<Vec<String>> {
    let Some(v) = v.get("extra_labels") else { return Ok(Vec::new()) };
    let label = |(key, value): &(std::borrow::Cow<[u8]>, Value)| {
        let value = value.string_bytes().with_context(|| format!("unexpected value for key={:?}", text(key)))?;
        Ok(format!("{}={}", text(key), text(value)))
    };
    v.object().and_then(|members| members.iter().map(label).collect()).context("cannot parse `extra_labels` field")
}

impl VmAccessClaim {
    pub(super) fn from_json(v: &Value) -> Result<Self> {
        let tenant = match v.get("tenant_id") {
            Some(t) => TenantId { account_id: int32(t, "account_id")?, project_id: int32(t, "project_id")? },
            None => TenantId::default(),
        };
        Ok(VmAccessClaim {
            tenant,
            extra_filters: string_list(v, "extra_filters")?,
            labels: labels(v)?,
            mode: match v.get("mode") {
                Some(mode) => mode.int64().context("unexpected `mode` value")?,
                None => 0,
            },
            metrics_account_id: uint32(v, "metrics_account_id")?,
            metrics_project_id: uint32(v, "metrics_project_id")?,
            metrics_extra_filters: string_list(v, "metrics_extra_filters")?,
            metrics_extra_labels: string_list(v, "metrics_extra_labels")?,
            logs_account_id: uint32(v, "logs_account_id")?,
            logs_project_id: uint32(v, "logs_project_id")?,
            logs_extra_filters: string_list(v, "logs_extra_filters")?,
            logs_extra_stream_filters: string_list(v, "logs_extra_stream_filters")?,
        })
    }
}
