//! <https://docs.openstack.org/api-ref/identity/v3/#authentication-and-token-management>
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use vm_http::url::Url;

use super::SdConfig;
use crate::discovery::common::from_json;
use crate::redact::redact_url;

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct AuthResponse {
    pub token: AuthToken,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct AuthToken {
    pub expires_at: String,
    pub catalog: Vec<CatalogItem>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct CatalogItem {
    pub name: String,
    #[serde(rename = "type")]
    pub r#type: String,
    pub endpoints: Vec<Endpoint>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct Endpoint {
    pub region_id: String,
    pub region_name: String,
    pub url: String,
    pub name: String,
    #[serde(rename = "type")]
    pub r#type: String,
    pub interface: String,
}

impl AuthResponse {
    pub fn expiration_msec(&self) -> Result<i64> {
        if self.token.expires_at.is_empty() {
            return Ok(0);
        }
        vm_util::timeutil::parse_time_msec(&self.token.expires_at)
            .map_err(|_| anyhow!("cannot parse auth credentials response: invalid expires_at"))
    }
}

pub(super) fn parse_auth_response(data: &[u8]) -> Result<AuthResponse> {
    from_json(data).map_err(|_| anyhow!("cannot parse auth credentials response of {} bytes", data.len()))
}

pub(super) fn get_compute_endpoint_url(catalog: &[CatalogItem], availability: &str, region: &str) -> Result<Url> {
    let found = catalog.iter().filter(|c| c.r#type == "compute").flat_map(|c| &c.endpoints).find(|ep| {
        ep.interface == availability && (region.is_empty() || region == ep.region_id || region == ep.region_name)
    });
    match found {
        Some(ep) => Url::parse(&ep.url).map_err(|_| anyhow!("cannot parse compute url {:?}", redact_url(&ep.url))),
        None => bail!("cannot find compute url for the given availability: {availability:?}, region: {region:?}"),
    }
}

#[derive(Serialize)]
struct Domain<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a str>,
}

#[derive(Default, Serialize)]
struct User<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    password: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    domain: Option<Domain<'a>>,
}

#[derive(Serialize)]
struct PasswordAuth<'a> {
    user: User<'a>,
}

#[derive(Default, Serialize)]
struct ApplicationCredential<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user: Option<User<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    secret: Option<&'a str>,
}

#[derive(Default, Serialize)]
struct Identity<'a> {
    methods: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    password: Option<PasswordAuth<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    application_credential: Option<ApplicationCredential<'a>>,
}

#[derive(Serialize)]
struct Auth<'a> {
    identity: Identity<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<Value>,
}

#[derive(Serialize)]
struct Request<'a> {
    auth: Auth<'a>,
}

fn domain<'a>(sdc: &'a SdConfig) -> Option<Domain<'a>> {
    if !sdc.domain_id.is_empty() {
        Some(Domain { id: Some(&sdc.domain_id), name: None })
    } else if !sdc.domain_name.is_empty() {
        Some(Domain { id: None, name: Some(&sdc.domain_name) })
    } else {
        None
    }
}

fn application_credential(sdc: &SdConfig) -> Result<ApplicationCredential<'_>> {
    if !sdc.application_credential_id.is_empty() {
        let Some(secret) = &sdc.application_credential_secret else { bail!("ApplicationCredentialSecret is empty") };
        return Ok(ApplicationCredential {
            id: Some(&sdc.application_credential_id),
            secret: Some(&secret.0),
            ..ApplicationCredential::default()
        });
    }
    let Some(secret) = &sdc.application_credential_secret else {
        bail!("missing application_credential_secret when application_credential_name is set")
    };
    let user = if !sdc.userid.is_empty() {
        User { id: Some(&sdc.userid), ..User::default() }
    } else {
        if sdc.username.is_empty() {
            bail!("username and userid is empty");
        }
        let Some(domain) = domain(sdc) else {
            bail!("domain_id and domain_name cannot be empty for application_credential_name auth")
        };
        User { name: Some(&sdc.username), domain: Some(domain), ..User::default() }
    };
    Ok(ApplicationCredential {
        name: Some(&sdc.application_credential_name),
        user: Some(user),
        secret: Some(&secret.0),
        ..ApplicationCredential::default()
    })
}

fn password_user(sdc: &SdConfig) -> Result<Option<User<'_>>> {
    if sdc.username.is_empty() && sdc.userid.is_empty() {
        bail!("username and userid is empty for username/password auth");
    }
    let password = sdc.password.as_ref().map(|p| p.0.as_str());
    let mut user = None;
    if !sdc.username.is_empty() {
        if !sdc.userid.is_empty() {
            bail!("both username and userid is present");
        }
        if sdc.domain_id.is_empty() && sdc.domain_name.is_empty() {
            bail!(" domain_id or domain_name is missing for username/password auth: {}", sdc.username);
        }
        if !sdc.domain_id.is_empty() && !sdc.domain_name.is_empty() {
            bail!("both domain_id and domain_name is present");
        }
        user = Some(User { name: Some(&sdc.username), password, domain: domain(sdc), ..User::default() });
    }
    if !sdc.userid.is_empty() {
        if !sdc.domain_id.is_empty() {
            bail!("both user_id and domain_id is present");
        }
        if !sdc.domain_name.is_empty() {
            bail!("both user_id and domain_name is present");
        }
        user = Some(User { id: Some(&sdc.userid), password, ..User::default() });
    }
    Ok(user)
}

fn scope(sdc: &SdConfig) -> Result<Option<Value>> {
    if !sdc.project_name.is_empty() {
        let domain = match (sdc.domain_id.as_str(), sdc.domain_name.as_str()) {
            ("", "") => bail!("domain_id or domain_name must present"),
            ("", name) => json!({"name": name}),
            (id, _) => json!({"id": id}),
        };
        return Ok(Some(json!({"project": {"name": sdc.project_name, "domain": domain}})));
    }
    if !sdc.project_id.is_empty() {
        return Ok(Some(json!({"project": {"id": sdc.project_id}})));
    }
    Ok(match (sdc.domain_id.as_str(), sdc.domain_name.as_str()) {
        ("", "") => None,
        ("", name) => Some(json!({"domain": {"name": name}})),
        (id, "") => Some(json!({"domain": {"id": id}})),
        _ => bail!("both domain_id and domain_name present"),
    })
}

/// The body of `POST /auth/tokens`.
pub(super) fn build_auth_request_body(sdc: &SdConfig) -> Result<Vec<u8>> {
    if sdc.password.is_none() && sdc.application_credential_id.is_empty() && sdc.application_credential_name.is_empty()
    {
        bail!("password and application credentials are missing");
    }
    let mut auth = Auth { identity: Identity::default(), scope: None };
    if sdc.password.is_none() {
        auth.identity.methods = vec!["application_credential"];
        auth.identity.application_credential = Some(application_credential(sdc)?);
    } else {
        auth.identity.methods = vec!["password"];
        auth.identity.password = password_user(sdc)?.map(|user| PasswordAuth { user });
        auth.scope = scope(sdc)?;
    }
    Ok(serde_json::to_vec(&Request { auth })?)
}

#[cfg(test)]
#[path = "auth_tests.rs"]
mod tests;
