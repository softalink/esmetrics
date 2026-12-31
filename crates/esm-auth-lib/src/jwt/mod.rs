//! `lib/jwt`: parsing and verification of JSON Web Tokens.
mod algo;
mod body;
mod claim;
mod curve;
mod der;
mod jwks;
mod key;
mod modint;
mod verifier_pool;
mod vm_access;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::alphabet::URL_SAFE;
use base64::engine::general_purpose::{GeneralPurpose, NO_PAD};
use esm_http::headers::Headers;
use esm_util::fastjson::Value;

pub use algo::Algorithm;
pub use claim::Claim;
pub use curve::Curve;
pub use jwks::parse_jwks;
pub use key::{EcdsaPublicKey, PublicKey, RsaPublicKey, parse_key};
pub use verifier_pool::{VerifierPool, VerifyError};
pub use vm_access::{TenantId, VmAccessClaim};

use body::Body;

const PREFIX: &str = "Bearer ";
const BAD_TOKEN_FORMAT: &str = "bad token format, must be jwt";

const MODE_READ: i64 = 1;
const MODE_WRITE: i64 = 2;

/// Go's decoder ignores the unused bits of the last character.
const BASE64_URL: GeneralPurpose = GeneralPurpose::new(&URL_SAFE, NO_PAD.with_decode_allow_trailing_bits(true));

/// Decodes unpadded base64url, with the errors of Go.
fn decode_b64_url(src: impl AsRef<[u8]>) -> Result<Vec<u8>> {
    let src = src.as_ref();
    BASE64_URL.decode(src).map_err(|_| {
        let is_valid = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
        // Without an invalid character, a single one is left over at the end.
        let at = src.iter().position(|b| !is_valid(b)).unwrap_or(src.len().saturating_sub(1));
        anyhow!("illegal base64 data at input byte {at}")
    })
}

/// Decodes a part of a token. It may use the standard alphabet instead of the one for URLs.
fn decode_b64(src: &str) -> Result<Vec<u8>> {
    if !src.contains(['+', '/']) {
        return decode_b64_url(src);
    }
    decode_b64_url(src.replace('+', "-").replace('/', "_"))
}

/// The string `key` of an object, `""` if it is missing.
fn string_from_json(v: &Value, key: &str) -> Result<String> {
    let Some(v) = v.get(key) else { return Ok(String::new()) };
    let s = v.string_bytes().with_context(|| format!("unexpected non-string value for key={key:?}"))?;
    Ok(String::from_utf8_lossy(s).into_owned())
}

#[derive(Debug, Default, PartialEq)]
struct Header {
    alg: String,
    typ: String,
    kid: String,
}

impl Header {
    fn parse(src: &str) -> Result<Self> {
        let data = decode_b64(src)?;
        let v = Value::parse(&data)?;
        if v.object().is_err() {
            bail!("unexpected non json object {{}} type: {:?}", v.type_name());
        }
        Ok(Header {
            alg: string_from_json(&v, "alg")?,
            typ: string_from_json(&v, "typ")?,
            kid: string_from_json(&v, "kid")?,
        })
    }
}

/// A parsed token; see <https://auth0.com/docs/tokens/json-web-tokens>.
#[derive(Debug)]
pub struct Token {
    header: Header,
    body: Body,
    /// The signed part.
    payload: Vec<u8>,
    signature: Vec<u8>,
}

/// JSON errors quote the input. A malformed token may be a secret of another kind, so they are cut.
fn hide_input(err: anyhow::Error) -> anyhow::Error {
    let text = format!("{err:#}");
    for reason in ["cannot parse JSON", "unexpected tail"] {
        if let Some(i) = text.find(reason) {
            return anyhow!("{}", &text[..i + reason.len()]);
        }
    }
    err
}

impl Token {
    /// Parses `src`, which may start with the `Bearer ` prefix. It must do so if `enforce_auth_prefix` is set.
    pub fn parse(src: &str, enforce_auth_prefix: bool) -> Result<Token> {
        // RFC 6750 allows only `Bearer`, but it refers to the syntax of RFC 2617, where the scheme is
        // case-insensitive.
        let has_prefix = src.as_bytes().get(..PREFIX.len()).is_some_and(|p| p.eq_ignore_ascii_case(PREFIX.as_bytes()));
        if enforce_auth_prefix && !has_prefix {
            bail!("wrong format, prefix: {PREFIX} is missing");
        }
        let src = if has_prefix { &src[PREFIX.len()..] } else { src };

        // A token has the structure header.body.signature
        let mut parts = src.splitn(3, '.');
        let (Some(header), Some(body), Some(signature)) = (parts.next(), parts.next(), parts.next()) else {
            bail!(BAD_TOKEN_FORMAT);
        };
        if header.is_empty() || body.is_empty() {
            bail!(BAD_TOKEN_FORMAT);
        }
        let parsed_body = Body::parse(body).map_err(hide_input).context("cannot parse token body")?;
        let parsed_header = Header::parse(header).map_err(hide_input).context("cannot parse token header")?;
        Ok(Token {
            header: parsed_header,
            body: parsed_body,
            payload: src.as_bytes()[..header.len() + 1 + body.len()].to_vec(),
            signature: decode_b64(signature).context("cannot decode token signature")?,
        })
    }

    /// Parses a token which must have the `vm_access` claim.
    pub fn new(auth: &str, enforce_auth_prefix: bool) -> Result<Token> {
        let token = Self::parse(auth, enforce_auth_prefix)?;
        if !token.has_vm_access_claim() {
            bail!("missing `vm_access` claim");
        }
        Ok(token)
    }

    /// [`new`](Self::new) for the value of the header `header_name`.
    pub fn from_headers(headers: &Headers, header_name: &str, enforce_auth_prefix: bool) -> Result<Token> {
        let auth = headers.value(header_name);
        if auth.is_empty() {
            bail!("jwt authorization header is missing");
        }
        Self::new(auth, enforce_auth_prefix)
    }

    pub fn has_vm_access_claim(&self) -> bool {
        self.body.has_vm_access
    }

    /// The `iss` claim, or `""`.
    pub fn issuer(&self) -> &str {
        &self.body.iss
    }

    /// Whether the token has all the given claims.
    pub fn match_claims(&self, claims: &[Claim]) -> bool {
        claims.iter().all(|c| c.matches(&self.body))
    }

    /// The `vm_access` claim; the default one if it is missing.
    pub fn vm_access(&self) -> &VmAccessClaim {
        &self.body.vm_access
    }

    /// Whether the token is expired at the given Unix time.
    pub fn is_expired(&self, now_secs: i64) -> bool {
        now_secs > self.body.exp
    }

    /// The Unix time of the `exp` claim; 0 if it is missing.
    pub fn expires_at(&self) -> i64 {
        self.body.exp
    }

    /// Whether the token allows writes. A missing mode allows everything.
    pub fn can_write(&self) -> bool {
        self.has_mode(MODE_WRITE)
    }

    /// Whether the token allows reads. A missing mode allows everything.
    pub fn can_read(&self) -> bool {
        self.has_mode(MODE_READ)
    }

    fn has_mode(&self, mode: i64) -> bool {
        self.body.vm_access.mode == 0 || self.body.vm_access.mode & mode > 0
    }

    /// The deprecated `extra_labels` of the `vm_access` claim as `key=value`.
    pub fn access_labels(&self) -> &[String] {
        &self.body.vm_access.labels
    }

    /// The deprecated `tenant_id` of the `vm_access` claim.
    pub fn tenant(&self) -> TenantId {
        self.body.vm_access.tenant
    }

    /// The deprecated `extra_filters` of the `vm_access` claim.
    pub fn extra_filters(&self) -> &[String] {
        &self.body.vm_access.extra_filters
    }
}

#[cfg(test)]
mod tests;
