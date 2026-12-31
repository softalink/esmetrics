//! The shared config and credentials files of the AWS SDK, by default `~/.aws/config` and `~/.aws/credentials`.
use std::collections::BTreeMap;

use anyhow::{Result, bail};

/// The environment variable `name`, unless it is empty.
pub(super) type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

pub(super) type Section = BTreeMap<String, String>;

/// The sections of the merged files by their profile name.
#[derive(Default)]
pub(super) struct SharedConfig {
    profiles: BTreeMap<String, Section>,
}

fn strip_comment(value: &str) -> &str {
    let end = [" #", " ;", "\t#", "\t;"].iter().filter_map(|c| value.find(c)).min();
    value[..end.unwrap_or(value.len())].trim()
}

fn parse(data: &str) -> Vec<(String, Section)> {
    let mut sections: Vec<(String, Section)> = Vec::new();
    for line in data.lines() {
        let trimmed = line.trim();
        // An indented line belongs to a nested setting, and nothing here has these.
        if trimmed.is_empty() || trimmed.starts_with(['#', ';']) || line.starts_with([' ', '\t']) {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('[') {
            let Some((name, _)) = rest.split_once(']') else { continue };
            let name = name.split_whitespace().collect::<Vec<_>>().join(" ").replace(['"', '\''], "");
            sections.push((name, Section::new()));
        } else if let Some((key, value)) = trimmed.split_once('=')
            && let Some((_, section)) = sections.last_mut()
        {
            section.insert(key.trim().to_ascii_lowercase(), strip_comment(value).to_owned());
        }
    }
    sections
}

/// The contents of the file, which counts as empty if it can't be read, as in the SDK.
fn read(path: &str) -> String {
    std::fs::read(path).map(|data| String::from_utf8_lossy(&data).into_owned()).unwrap_or_default()
}

impl SharedConfig {
    /// Loads both files. An empty path means the default one.
    pub fn load(config_path: &str, credentials_path: &str, env: Env<'_>) -> SharedConfig {
        let path = |explicit: &str, name: &str, file: &str| {
            let default = || {
                env(name)
                    .unwrap_or_else(|| format!("{}/.aws/{file}", env(esm_runtime::os::HOME_VAR).unwrap_or_default()))
            };
            if explicit.is_empty() { default() } else { explicit.to_owned() }
        };
        let config = read(&path(config_path, "AWS_CONFIG_FILE", "config"));
        let credentials = read(&path(credentials_path, "AWS_SHARED_CREDENTIALS_FILE", "credentials"));
        Self::from_data(&config, &credentials)
    }

    fn from_data(config: &str, credentials: &str) -> SharedConfig {
        let mut result = SharedConfig::default();
        for (name, section) in parse(config) {
            // Other sections must have the prefix in this file.
            let profile = match name.strip_prefix("profile ") {
                Some(profile) => profile,
                None if name.eq_ignore_ascii_case("default") => "default",
                None => continue,
            };
            result.profiles.entry(profile.to_owned()).or_default().extend(section);
        }
        for (name, section) in parse(credentials) {
            if !name.starts_with("profile ") {
                result.profiles.entry(name).or_default().extend(section);
            }
        }
        result
    }

    pub fn profile(&self, name: &str) -> Option<&Section> {
        self.profiles.get(name)
    }
}

/// The value of `key`, or `""`.
pub(super) fn get<'a>(section: &'a Section, key: &str) -> &'a str {
    section.get(key).map_or("", String::as_str)
}

/// The static credentials of a profile: the access key, the secret key and the session token.
pub(super) fn static_keys<'a>(name: &str, section: &'a Section) -> Result<Option<[&'a str; 3]>> {
    let keys = ["aws_access_key_id", "aws_secret_access_key", "aws_session_token"].map(|key| get(section, key));
    match (keys[0].is_empty(), keys[1].is_empty()) {
        (true, true) => Ok(None),
        (false, false) => Ok(Some(keys)),
        _ => bail!("partial credentials found for profile {name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_files() {
        let config = "# comment\n[default]\nregion = eu-west-1 # inline\n; other\ns3 =\n  max_concurrent = 1\n  region = x\n\
            [profile  \"my prof\"]\nRole_Arn=arn\nsource_profile=default\n[ignored]\nregion=y\n[services s]\na=b\n";
        let credentials = "[default]\naws_access_key_id=AK\naws_secret_access_key = a#b;c==\n[ignored]\naws_access_key_id=1\n\
            [profile x]\na=b\ngarbage\n";
        let c = SharedConfig::from_data(config, credentials);
        assert_eq!(c.profiles.keys().map(String::as_str).collect::<Vec<_>>(), ["default", "ignored", "my prof"]);
        let default = c.profile("default").unwrap();
        assert_eq!(get(default, "region"), "eu-west-1");
        assert_eq!(static_keys("default", default).unwrap(), Some(["AK", "a#b;c==", ""]));
        assert_eq!(get(c.profile("my prof").unwrap(), "role_arn"), "arn");
        let err = static_keys("ignored", c.profile("ignored").unwrap()).unwrap_err().to_string();
        assert_eq!(err, "partial credentials found for profile ignored");
        assert_eq!(get(c.profile("ignored").unwrap(), "region"), "");
    }
}
