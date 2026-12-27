//! Port of `app/vmalert`: evaluates alerting and recording rules against a datasource.
pub mod config;
pub mod datasource;
mod doublestar;
pub mod flags;
pub mod json;
pub mod notifier;
pub mod remoteread;
pub mod remotewrite;
pub mod rule;
pub mod templates;
#[cfg(test)]
mod testutil;
pub mod vmalertutil;
