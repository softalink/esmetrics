//! `lib/htmlcomponents`: the parts shared by the `/targets`-like pages.
use crate::httpserver::html_escape;

const COMMON_HEADER: &str = r##"<meta charset="utf-8" /><meta name="viewport" content="width=device-width, initial-scale=1" /><link href="static/css/bootstrap.min.css" rel="stylesheet" /><link rel="icon" href="favicon.ico"/>"##;
const NAVBAR: &str = r##"<div class="navbar navbar-dark bg-dark box-shadow"><div class="d-flex justify-content-between"><a href="." class="navbar-brand d-flex align-items-center ms-3" title="Secure, fast, memory-safe time-series database"><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="20" height="20" class="me-1"><path fill="#122B4A" stroke="#4879B2" d="M12 1.1 21.4 4.5V12c0 5.6-4.1 9.7-9.4 10.9C6.7 21.7 2.6 17.6 2.6 12V4.5Z"/><polyline points="5.3,13.9 7.9,13.1 9.4,14.6 10.9,9.4 12,15.8 13.9,5.6 15.4,15 16.9,11.6 18.8,12.4" fill="none" stroke="#2BD9A0" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg><strong>EsMetrics</strong></a></div></div>"##;
const ERROR_PREFIX: &str = r##"<div class="alert alert-danger d-flex align-items-center" role="alert"><svg class="bi flex-shrink-0 me-2" width="24" height="24" role="img" aria-label="Danger:"><use xlink:href="#exclamation-triangle-fill"/></svg><div>"##;
const ERROR_SUFFIX: &str = r##"</div></div>"##;

pub fn common_header(out: &mut String) {
    out.push_str(COMMON_HEADER);
}

pub fn navbar(out: &mut String) {
    out.push_str(NAVBAR);
}

pub fn error_notification(out: &mut String, error: &str) {
    out.push_str(ERROR_PREFIX);
    out.push_str(&html_escape(error));
    out.push_str(ERROR_SUFFIX);
}
