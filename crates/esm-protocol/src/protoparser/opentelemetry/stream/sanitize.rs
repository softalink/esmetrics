//! Conversion of OpenTelemetry names into the Prometheus naming.
use std::borrow::Cow;

use esm_runtime::flag;

use crate::prompb::MetricType;
use crate::promrelabel::sanitize_label_name;
use crate::protoparser::opentelemetry::pb::MetricMetadata;

flag!(USE_PROMETHEUS_NAMING: bool, "opentelemetry.usePrometheusNaming", false,
    "Whether to convert metric names and labels into Prometheus-compatible format for the metrics ingested via OpenTelemetry protocol; \
     see https://docs.victoriametrics.com/victoriametrics/integrations/opentelemetry/");
flag!(CONVERT_METRIC_NAMES: bool, "opentelemetry.convertMetricNamesToPrometheus", false,
    "Whether to convert only metric names into Prometheus-compatible format for the metrics ingested via OpenTelemetry protocol; \
     see https://docs.victoriametrics.com/victoriametrics/integrations/opentelemetry/");
flag!(UNDERSCORE_SANITIZATION: bool, "opentelemetry.labelNameUnderscoreSanitization", true,
    "Whether to enable prepending of 'key' to labels starting with '_' when -opentelemetry.usePrometheusNaming is enabled. \
     Reserved labels starting with '__' are not modified. See https://docs.victoriametrics.com/victoriametrics/integrations/opentelemetry/");

/// The naming flags.
#[derive(Clone, Copy, Debug)]
pub(super) struct Naming {
    pub labels: bool,
    pub metric_names: bool,
    pub underscore_sanitization: bool,
}

impl Naming {
    pub(super) fn from_flags() -> Self {
        let labels = *USE_PROMETHEUS_NAMING.get();
        Self {
            labels,
            metric_names: labels || *CONVERT_METRIC_NAMES.get(),
            underscore_sanitization: *UNDERSCORE_SANITIZATION.get(),
        }
    }

    pub(super) fn label_name<'a>(&self, name: &Cow<'a, [u8]>) -> Cow<'a, [u8]> {
        if !self.labels {
            return name.clone();
        }
        let name = String::from_utf8_lossy(name);
        Cow::Owned(sanitize_prometheus_label_name(&name, self.underscore_sanitization).into_bytes())
    }

    pub(super) fn metric_name<'a>(&self, mm: &MetricMetadata<'a>) -> Cow<'a, [u8]> {
        if !self.metric_names {
            return mm.name.clone();
        }
        Cow::Owned(sanitize_prometheus_metric_name(mm).into_bytes())
    }
}

fn sanitize_prometheus_label_name(name: &str, underscore_sanitization: bool) -> String {
    let name = sanitize_label_name(name);
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        format!("key_{name}")
    } else if underscore_sanitization && name.starts_with('_') && !name.starts_with("__") {
        format!("key{name}")
    } else {
        name
    }
}

/// The unit suffix of Prometheus names. This table and the one of `per_unit_name` are from
/// <https://github.com/open-telemetry/opentelemetry-collector-contrib/blob/b8655058501bed61a06bb660869051491f46840b/pkg/translator/prometheus/normalize_name.go>,
/// Copyright The OpenTelemetry Authors, Apache License 2.0.
fn unit_name(unit: &str) -> &str {
    match unit {
        "d" => "days",
        "h" => "hours",
        "min" => "minutes",
        "s" => "seconds",
        "ms" => "milliseconds",
        "us" => "microseconds",
        "ns" => "nanoseconds",
        "By" => "bytes",
        "KiBy" => "kibibytes",
        "MiBy" => "mebibytes",
        "GiBy" => "gibibytes",
        "TiBy" => "tibibytes",
        "KBy" => "kilobytes",
        "MBy" => "megabytes",
        "GBy" => "gigabytes",
        "TBy" => "terabytes",
        "m" => "meters",
        "V" => "volts",
        "A" => "amperes",
        "J" => "joules",
        "W" => "watts",
        "g" => "grams",
        "Cel" => "celsius",
        "Hz" => "hertz",
        "1" => "",
        "%" => "percent",
        other => other,
    }
}

fn per_unit_name(unit: &str) -> &str {
    match unit {
        "s" => "second",
        "m" => "minute",
        "h" => "hour",
        "d" => "day",
        "w" => "week",
        "mo" => "month",
        "y" => "year",
        other => other,
    }
}

/// See <https://github.com/open-telemetry/opentelemetry-collector-contrib/tree/main/pkg/translator/prometheus>.
fn sanitize_prometheus_metric_name(mm: &MetricMetadata) -> String {
    let name = String::from_utf8_lossy(&mm.name);
    let unit = String::from_utf8_lossy(mm.unit);
    let mut tokens: Vec<&str> = name.split(['/', '_', '.', '-', ':', ' ']).filter(|t| !t.is_empty()).collect();

    let (main, per) = unit.split_once('/').unwrap_or((&unit, ""));
    let (main, per) = (main.trim(), per.trim());
    if !main.is_empty() && !main.contains('{') {
        let main = unit_name(main);
        if !main.is_empty() && !tokens.contains(&main) {
            tokens.push(main);
        }
    }
    if !per.is_empty() && !per.contains('{') {
        let per = per_unit_name(per);
        if !per.is_empty() && !tokens.contains(&per) {
            tokens.extend(["per", per]);
        }
    }

    let suffix = if mm.metric_type == MetricType::COUNTER {
        Some("total")
    } else if unit == "1" && mm.metric_type == MetricType::GAUGE {
        Some("ratio")
    } else {
        None
    };
    if let Some(suffix) = suffix {
        // Move the suffix to the end.
        if let Some(i) = tokens.iter().position(|&t| t == suffix) {
            tokens.remove(i);
        }
        tokens.push(suffix);
    }
    tokens.join("_")
}

#[cfg(test)]
mod tests;
