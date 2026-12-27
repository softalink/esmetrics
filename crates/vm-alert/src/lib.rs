//! Port of `app/vmalert`: evaluates alerting and recording rules against a datasource.
pub mod config;
pub mod datasource;
mod doublestar;
pub mod flags;
pub mod notifier;
pub mod templates;
#[cfg(test)]
mod testutil;
pub mod vmalertutil;
