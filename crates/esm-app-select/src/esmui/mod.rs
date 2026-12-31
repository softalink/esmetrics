//! `vmui.go` and the serving of the web interface, which `tools/build_esmui.sh` builds from upstream's vmui.
use std::io::Write as _;

use anyhow::{Context, Result, bail};
use esm_http::httpserver::{Request, ResponseWriter};
use esm_runtime::{buildinfo, flag};

mod dashboards;
mod file_server;
mod files;

pub(crate) use file_server::serve;
pub(crate) use files::FILES;

flag!(VMUI_CUSTOM_DASHBOARDS_PATH: String, "vmui.customDashboardsPath", String::new(),
    "Optional path to vmui dashboards. See https://github.com/VictoriaMetrics/VictoriaMetrics/tree/master/app/vmui/packages/vmui/public/dashboards");
flag!(VMUI_DEFAULT_TIMEZONE: String, "vmui.defaultTimezone", String::new(),
    "The default timezone to be used in vmui. Timezone must be a valid IANA Time Zone. For example: America/New_York, Europe/Berlin, Etc/GMT+3 or Local");

/// The response of `/vmui/config.json`.
pub(crate) fn config(vmalert_enabled: bool) -> String {
    let data = file_server::read(files::FILES, "vmui/config.json").unwrap_or_default();
    let cfg: serde_json::Value = serde_json::from_slice(data).unwrap_or_default();
    let license = cfg["license"]["type"].as_str().unwrap_or("");
    // The short version is empty for builds without tags.
    let version = match buildinfo::short_version() {
        "" => buildinfo::version(),
        v => v,
    };
    format!(
        r#"{{"version":{},"license":{{"type":{}}},"vmalert":{{"enabled":{vmalert_enabled}}}}}"#,
        dashboards::json_string(version),
        dashboards::json_string(license)
    )
}

/// Sets the content type which Go sets after the status. Its server drops such a header unless
/// it holds the status back for compression, so only clients accepting gzip get it, and for the
/// other ones the type is detected from the body.
pub(crate) fn set_late_content_type(w: &mut ResponseWriter, r: &Request) {
    if r.header("Accept-Encoding").contains("gzip") {
        w.set_header("Content-Type", "application/json");
    }
}

fn write_success_response(w: &mut ResponseWriter, r: &Request, data: &[u8]) {
    set_late_content_type(w, r);
    w.write_header(200);
    let _ = w.write_all(data);
}

/// Handles `/vmui/custom-dashboards`.
pub(crate) fn custom_dashboards(w: &mut ResponseWriter, r: &Request) -> Result<()> {
    let path = VMUI_CUSTOM_DASHBOARDS_PATH.get();
    if path.is_empty() {
        write_success_response(w, r, br#"{"dashboardsSettings": []}"#);
        return Ok(());
    }
    let settings = dashboards::collect(path).with_context(|| {
        format!("cannot collect dashboards settings by -vmui.customDashboardsPath={}", esm_runtime::gofmt::Quoted(path))
    })?;
    write_success_response(w, r, settings.as_bytes());
    Ok(())
}

/// The name of the location, as Go's `time.LoadLocation` reports it.
fn location_name(name: &str) -> Result<&str> {
    let quoted = || esm_runtime::gofmt::Quoted(name).to_string();
    match name {
        "" | "UTC" => return Ok("UTC"),
        "Local" => return Ok("Local"),
        _ => {}
    }
    if name.contains("..") || name.starts_with(['/', '\\']) {
        bail!("cannot load timezone {}: time: invalid location name", quoted());
    }
    if cfg!(windows) && esm_runtime::tz::Location::load(name).is_ok() {
        return Ok(name);
    }
    let dirs = ["/usr/share/zoneinfo", "/usr/share/lib/zoneinfo", "/usr/lib/locale/TZ"];
    let zoneinfo = std::env::var("ZONEINFO").ok();
    let is_tz_file =
        |dir: &str| std::fs::read(std::path::Path::new(dir).join(name)).is_ok_and(|data| data.starts_with(b"TZif"));
    if zoneinfo.iter().map(String::as_str).chain(dirs).any(is_tz_file) {
        return Ok(name);
    }
    bail!("cannot load timezone {}: unknown time zone {name}", quoted())
}

/// Handles `/vmui/timezone`.
pub(crate) fn timezone(w: &mut ResponseWriter, r: &Request) -> Result<()> {
    let name = location_name(VMUI_DEFAULT_TIMEZONE.get())?;
    let response = format!(r#"{{"timezone": {}}}"#, esm_runtime::gofmt::Quoted(name));
    write_success_response(w, r, response.as_bytes());
    Ok(())
}

/// Serves `config` as `/vmui/config.json`.
pub(crate) fn serve_config(w: &mut ResponseWriter, _r: &Request, config: &str) {
    w.set_header("Content-Type", "application/json");
    let _ = w.write_all(config.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_names() {
        assert_eq!(location_name("").unwrap(), "UTC");
        assert_eq!(location_name("Local").unwrap(), "Local");
        let err = location_name("No/Such_Zone").unwrap_err();
        assert_eq!(err.to_string(), r#"cannot load timezone "No/Such_Zone": unknown time zone No/Such_Zone"#);
        let err = location_name("../etc/passwd").unwrap_err();
        assert_eq!(err.to_string(), r#"cannot load timezone "../etc/passwd": time: invalid location name"#);
    }

    #[test]
    fn config_of_the_embedded_file() {
        let got = config(true);
        assert!(got.ends_with(r#","license":{"type":"opensource"},"vmalert":{"enabled":true}}"#), "{got}");
    }

    /// The expected response is the one of the Go binary for the same files.
    #[test]
    fn collects_dashboards_like_go() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, data: &str| std::fs::write(dir.path().join(name), data).unwrap();
        write(
            "a.json",
            r#"{"title":"T<&>","extra":1,"rows":[{"title":"r","panels":[{"title":"p","unit":"s","expr":["up>0"],"width":3},{"expr":null,"showLegend":false,"alias":[]}]}]}"#,
        );
        write("b.json", r#"{"title":"norows"}"#);
        write("c.txt", "x");
        let got = dashboards::collect(dir.path().to_str().unwrap()).unwrap();
        assert_eq!(
            got,
            r#"{"dashboardsSettings":[{"title":"T\u003c\u0026\u003e","rows":[{"title":"r","panels":[{"title":"p","unit":"s","expr":["up\u003e0"],"showLegend":true,"width":3},{"expr":null,"showLegend":false}]}]}]}"#
        );
        write("d.json", r#"{"rows":"x"}"#);
        let err = dashboards::collect(dir.path().to_str().unwrap()).unwrap_err();
        assert!(format!("{err:#}").contains("cannot parse file"), "{err:#}");
        assert!(dashboards::collect("/no/such/dir").unwrap_err().to_string().starts_with("cannot find folder"));
    }
}
