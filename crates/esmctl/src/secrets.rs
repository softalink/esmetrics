//! Keeping our credentials out of texts which come from servers: they may echo our requests.
use anyhow::{Error, anyhow};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use esm_http::url::Url;
use esm_runtime::redact;

/// The values of headers which aren't known to be credentials are hidden from this length on.
const MIN_SECRET_LEN: usize = 8;

/// Replaces the credentials of a client in the texts of the server it talks to.
#[derive(Clone, Default)]
pub struct Masker(Vec<String>);

impl Masker {
    /// `headers` has the format of `--vm-headers`: `name:value^^name:value`.
    pub fn new(addr: &str, username: &str, password: &str, bearer_token: &str, headers: &str) -> Masker {
        let mut secrets = Vec::new();
        let mut add_basic_auth = |username: &str, password: &str| {
            if !password.is_empty() {
                secrets.push(STANDARD.encode(format!("{username}:{password}")));
                secrets.push(password.to_owned());
            }
        };
        add_basic_auth(username, password);
        if let Ok(url) = Url::parse(addr)
            && let Some(user) = &url.user
        {
            add_basic_auth(&user.username, user.password.as_deref().unwrap_or_default());
        }
        secrets.push(bearer_token.to_owned());
        for (name, value) in headers.split("^^").filter_map(|h| h.split_once(':')) {
            let value = value.trim();
            // Any header may be a credential, but replacing short values like tenants would garble the texts.
            if redact::is_secret_header(name.trim()) || value.len() >= MIN_SECRET_LEN {
                secrets.push(value.to_owned());
            }
        }
        secrets.retain(|s| !s.is_empty());
        // A secret may contain another one.
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        Masker(secrets)
    }

    pub fn mask(&self, text: &[u8]) -> String {
        let text = String::from_utf8_lossy(text).into_owned();
        self.0.iter().fold(text, |text, secret| text.replace(secret.as_str(), "xxxxx"))
    }

    /// For errors which quote responses.
    pub fn mask_error(&self, err: Error) -> Error {
        anyhow!(self.mask(format!("{err:#}").as_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_echoed_credentials() {
        let m = Masker::new("http://u:urlpass@host", "user", "s3cret", "tok123", "X-Api-Key: k42^^X-Org: 7");
        let echoed = format!("{} s3cret urlpass Bearer tok123 k42 org 7", STANDARD.encode("user:s3cret"));
        assert_eq!(m.mask(echoed.as_bytes()), "xxxxx xxxxx xxxxx Bearer xxxxx xxxxx org 7");
        let m = Masker::new("", "", "", "", "X-Custom: long value^^X-Scope-OrgID: 7");
        assert_eq!(m.mask(b"X-Custom: long value, X-Scope-OrgID: 7"), "X-Custom: xxxxx, X-Scope-OrgID: 7");
        assert_eq!(Masker::default().mask(b"abc"), "abc");
    }
}
