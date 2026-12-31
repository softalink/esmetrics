//! Loading the config and following its changes.
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, never, select, tick};
use esm_http::client::read_file_or_http;
use esm_runtime::gofmt::Quoted;
use esm_runtime::{errorf, infof, metrics, redact};
use esm_util::fasttime;
use parking_lot::Mutex;

use super::config::{AuthConfig, User, parse_auth_config, parse_auth_config_users};
use super::flags;
use super::jwt_users::parse_jwt_users;
use super::metrics::{CONFIG_RELOAD_ERRORS, CONFIG_RELOADS, CONFIG_SUCCESS, CONFIG_TIMESTAMP};
use super::oidc::OidcDiscovererPool;
use super::proxy::Gateway;
use super::sso::normalize_sso_configs;

/// The config in use.
#[derive(Default)]
pub(super) struct State {
    pub ac: AuthConfig,
    /// The source of the config; `None` before the first one is loaded.
    data: Option<Vec<u8>>,
    /// The users without JWT by their auth tokens.
    pub users: HashMap<String, Arc<User>>,
    pub jwt_users: Vec<Arc<User>>,
    oidc: Mutex<OidcDiscovererPool>,
}

impl State {
    fn parse(data: Vec<u8>) -> Result<Self> {
        let mut ac = parse_auth_config(&data).context("failed to parse auth config")?;
        normalize_sso_configs(&mut ac.sso).context("invalid SSO config")?;
        let mut oidc = OidcDiscovererPool::default();
        let jwt_users = parse_jwt_users(&mut ac, &mut oidc).context("failed to parse JWT users from auth config")?;
        for config in ac.sso.iter().flatten().filter_map(|c| c.oidc.as_ref()) {
            oidc.subscribe_to_metadata(&config.issuer, &config.metadata);
        }
        let users = parse_auth_config_users(&mut ac).context("failed to parse users from auth config")?;
        oidc.start_discovery();
        Ok(State { ac, data: Some(data), users, jwt_users, oidc: Mutex::new(oidc) })
    }

    fn stop(&self) {
        let users = self.users.values().chain(&self.jwt_users).chain(&self.ac.unauthorized_user);
        users.for_each(|user| user.stop_health_checks());
        metrics::unregister_set(&self.ac.ms, true);
        self.oidc.lock().stop_discovery();
    }
}

impl Gateway {
    /// Loads the config from `-auth.config` and applies it. Returns false if it hasn't changed.
    pub fn reload_auth_config(&self) -> Result<bool> {
        let path = flags::AUTH_CONFIG_PATH.get();
        let shown = redact::url(path);
        let data =
            read_file_or_http(path).with_context(|| format!("failed to read -auth.config={}", Quoted(&shown)))?;
        let is_new = self
            .reload_auth_config_data(data)
            .with_context(|| format!("failed to parse -auth.config={}", Quoted(&shown)))?;
        if is_new {
            let state = self.state();
            infof!(
                "loaded information about {} users from -auth.config={}",
                state.users.len() + state.jwt_users.len(),
                Quoted(&shown)
            );
        }
        Ok(is_new)
    }

    /// Applies the config in `data`. Returns false if it hasn't changed.
    pub fn reload_auth_config_data(&self, data: Vec<u8>) -> Result<bool> {
        let _guard = self.reload.lock();
        if self.state().data.as_ref() == Some(&data) {
            return Ok(false);
        }
        let new = Arc::new(State::parse(data)?);
        let old = self.state();
        old.stop();
        metrics::register_set(&new.ac.ms);
        *self.state.write() = new;
        Ok(true)
    }

    /// Reloads the config on SIGHUP and at every `-configCheckInterval`, until `stopped` is disconnected.
    pub fn follow_auth_config(&self, sighup: &Receiver<i32>, stopped: &Receiver<()>) {
        let interval = *flags::CONFIG_CHECK_INTERVAL.get();
        let refresh = if interval > Duration::ZERO { tick(interval) } else { never() };
        loop {
            select! {
                recv(stopped) -> _ => return,
                recv(refresh) -> _ => {}
                recv(sighup) -> _ => {
                    infof!(
                        "SIGHUP received; loading -auth.config={}",
                        Quoted(&redact::url(flags::AUTH_CONFIG_PATH.get()))
                    );
                }
            }
            self.update_auth_config();
        }
    }

    fn update_auth_config(&self) {
        CONFIG_RELOADS.inc();
        match self.reload_auth_config() {
            Ok(is_new) => {
                CONFIG_SUCCESS.set(1.0);
                if is_new {
                    CONFIG_TIMESTAMP.set(fasttime::unix_timestamp());
                }
            }
            Err(err) => {
                errorf!("failed to load auth config; using the last successfully loaded config; error: {:#}", err);
                CONFIG_SUCCESS.set(0.0);
                CONFIG_RELOAD_ERRORS.inc();
            }
        }
    }
}
