//! `~/.aws/credentials` and `~/.aws/config`.
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use esm_runtime::os::HOME_VAR;

use super::config::{Credentials, getenv};

fn path_of(env_name: &str, file: &str) -> Result<PathBuf> {
    let path = getenv(env_name);
    if !path.is_empty() {
        return Ok(path.into());
    }
    let home = getenv(HOME_VAR);
    if home.is_empty() {
        bail!("cannot get home directory: ${HOME_VAR} is not defined");
    }
    Ok(PathBuf::from(home).join(".aws").join(file))
}

/// Returns `None` if the file doesn't exist.
fn read(path: &PathBuf) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("cannot read {path:?}")),
    }
}

/// The key-value pairs of `section`; `None` if it is absent or empty.
pub(super) fn read_section(data: &[u8], section: &str) -> Option<BTreeMap<String, String>> {
    let data = String::from_utf8_lossy(data);
    let section = section.trim();
    let mut result = BTreeMap::new();
    let mut in_section = false;
    // `#` is the only comment character.
    for line in data.split('\n').map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if let Some(header) = line.strip_prefix('[') {
            let Some((header, _)) = header.split_once(']') else { continue };
            // Quotes are used for names with spaces, e.g. [profile "my profile"].
            in_section = header.trim().replace('"', "").eq_ignore_ascii_case(section);
        } else if in_section && let Some((key, value)) = line.split_once('=') {
            result.insert(key.trim().to_owned(), value.trim().to_owned());
        }
    }
    (!result.is_empty()).then_some(result)
}

/// The static credentials of `profile`; `None` if there are none.
pub(super) fn read_shared_credentials(profile: &str) -> Result<Option<Credentials>> {
    let path = path_of("AWS_SHARED_CREDENTIALS_FILE", "credentials")?;
    let Some(section) = read(&path)?.and_then(|data| read_section(&data, profile)) else { return Ok(None) };
    let get = |key: &str| section.get(key).cloned().unwrap_or_default();
    let (access_key_id, secret_access_key) = (get("aws_access_key_id"), get("aws_secret_access_key"));
    if access_key_id.is_empty() || secret_access_key.is_empty() {
        bail!("missing aws_access_key_id or aws_secret_access_key for profile {profile:?} in {path:?}");
    }
    Ok(Some(Credentials { access_key_id, secret_access_key, token: get("aws_session_token"), expiration: None }))
}

/// `source_profile` and `role_arn` of `profile`.
pub(super) fn read_aws_config_file(profile: &str) -> Result<(String, String)> {
    let path = path_of("AWS_CONFIG_FILE", "config")?;
    // Named profiles have a "profile " prefix in this file, except "default".
    let name = if profile == "default" { profile.to_owned() } else { format!("profile {profile}") };
    let section = read(&path)?.and_then(|data| read_section(&data, &name)).unwrap_or_default();
    let get = |key: &str| section.get(key).cloned().unwrap_or_default();
    Ok((get("source_profile"), get("role_arn")))
}
