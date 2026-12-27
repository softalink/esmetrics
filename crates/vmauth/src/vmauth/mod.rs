//! `app/vmauth`.
mod app;
mod body;
mod config;
mod discovery;
mod flags;
mod jwt_users;
mod limiter;
mod metrics;
mod oidc;
mod proxy;
mod reload;
mod requests;
mod sso;
mod sso_page;
mod target_url;
mod url_prefix;
mod yaml;

#[cfg(test)]
mod tests;

pub use app::main;
pub use body::{BufferSizes, RequestBody, buffer_request_body};
pub use limiter::Context;
