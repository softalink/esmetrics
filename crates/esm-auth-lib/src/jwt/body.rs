//! The body of a token.
use anyhow::{Context, Result, bail};
use esm_util::fastjson::Value;

use super::decode_b64;
use super::vm_access::VmAccessClaim;

/// A JSON value which owns its data, so it can live in a token.
#[derive(Debug)]
pub(super) enum Json {
    /// `null` and other values which no claim matches.
    Null,
    /// The text of a number or a boolean.
    Literal(Vec<u8>),
    String(Vec<u8>),
    Array(Vec<Json>),
    Object(Vec<(Vec<u8>, Json)>),
}

impl From<&Value<'_>> for Json {
    fn from(v: &Value) -> Self {
        match v {
            Value::Null => Json::Null,
            Value::Bool(b) => Json::Literal(b.to_string().into_bytes()),
            Value::Number(n) => Json::Literal(n.to_vec()),
            Value::String(s) => Json::String(s.to_vec()),
            Value::Array(items) => Json::Array(items.iter().map(Json::from).collect()),
            Value::Object(members) => Json::Object(members.iter().map(|(k, v)| (k.to_vec(), v.into())).collect()),
        }
    }
}

impl Json {
    /// Follows the keys of objects and the indexes of arrays.
    pub fn get_path(&self, keys: &[String]) -> Option<&Json> {
        keys.iter().try_fold(self, |v, key| match v {
            Json::Array(items) => items.get(key.parse::<usize>().ok()?),
            Json::Object(members) => members.iter().find(|(k, _)| k == key.as_bytes()).map(|(_, v)| v),
            _ => None,
        })
    }
}

#[derive(Debug)]
pub(super) struct Body {
    /// Expiration time, in seconds since the Unix epoch.
    pub exp: i64,
    /// Only its type matters. Issue time, in seconds since the Unix epoch.
    #[cfg_attr(not(test), expect(dead_code))]
    pub iat: i64,
    pub iss: String,
    #[cfg_attr(not(test), expect(dead_code))]
    pub jti: String,
    pub scope: String,
    pub vm_access: VmAccessClaim,
    pub has_vm_access: bool,
    /// The whole body, for matching claims.
    pub all_claims: Json,
    /// The `vm_access` claim if it was encoded as a string.
    pub vm_access_object: Option<Json>,
}

impl Body {
    pub fn parse(src: &str) -> Result<Self> {
        let data = decode_b64(src)?;
        let v = Value::parse(&data)?;
        if v.object().is_err() {
            bail!("unexpected non json object; type: {:?}", v.type_name());
        }
        let int = |key: &str| match v.get(key) {
            Some(n) => n.int64().with_context(|| format!("cannot parse `{key}` field")),
            None => Ok(0),
        };
        let (exp, iat) = (int("exp")?, int("iat")?);
        let iss = match v.get("iss") {
            Some(iss) => iss.string_bytes().context("cannot parse `iss` field")?,
            None => b"",
        };

        let mut vm_access_object = None;
        let vm_access = match v.get("vm_access") {
            None | Some(Value::Null) => None,
            Some(claim @ Value::Object(_)) => Some(VmAccessClaim::from_json(claim)?),
            // Some identity providers encode custom claims as a string.
            Some(Value::String(s)) => {
                let claim = Value::parse(s).context("cannot parse `vm_access` string json")?;
                vm_access_object = Some(Json::from(&claim));
                let claim = VmAccessClaim::from_json(&claim);
                Some(claim.context("cannot parse `vm_access` values from string json")?)
            }
            Some(other) => {
                bail!("unexpected type for `vm_access` field; got: {:?}, want object {{}}", other.type_name())
            }
        };

        // Some identity providers encode the scope as a string and some as an array.
        let scope = match v.get("scope") {
            None => Vec::new(),
            Some(Value::String(s)) => s.to_vec(),
            Some(Value::Array(items)) => {
                let items: Vec<_> = items.iter().map(|v| v.string_bytes().unwrap_or_default()).collect();
                items.join(&b' ')
            }
            Some(other) => {
                bail!("unexpected type for `scope` field; got {:?}, want String or []String", other.type_name())
            }
        };
        let text = |s: &[u8]| String::from_utf8_lossy(s).into_owned();
        Ok(Body {
            exp,
            iat,
            iss: text(iss),
            jti: text(v.get_string_bytes("jti")),
            scope: text(&scope),
            has_vm_access: vm_access.is_some(),
            vm_access: vm_access.unwrap_or_default(),
            all_claims: Json::from(&v),
            vm_access_object,
        })
    }
}
