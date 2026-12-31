//! HTTP server, client and auth: `lib/httpserver`, `lib/netutil`, `lib/promauth` and friends.
pub mod auth;
pub mod awsapi;
mod cancel;
pub mod client;
pub mod cookie;
pub mod handshake;
pub mod headers;
pub mod htmlcomponents;
pub mod httpserver;
pub mod httputil;
pub mod netutil;
pub mod promauth;
pub mod proxy;
pub mod pushmetrics;
pub mod tenantmetrics;
mod text;
pub mod tls;
pub mod url;
mod wire;
pub use cancel::Canceler;
pub use esm_util::writeconcurrencylimiter;

/// The year, month and day of a number of days since 1970-01-01.
fn civil_date(days: u64) -> (u64, u32, u32) {
    // Years starting in March put the leap day last.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    (year, month as u32, day as u32)
}

#[cfg(test)]
mod security_tests;
