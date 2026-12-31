//! Matching the claims of a token.
use anyhow::{Context, Result};
use esm_util::regexutil::{self, CompiledRegex};

use super::body::{Body, Json};

/// A claim which a token must have, for [`Token::match_claims`](super::Token::match_claims).
#[derive(Debug)]
pub struct Claim {
    nested_keys: Vec<String>,
    value_re: CompiledRegex,
}

impl Claim {
    /// Creates a claim from a key and an anchored regular expression for its value.
    ///
    /// Dots separate the keys of nested objects and the indexes of arrays. A dot which belongs to a key
    /// is written as `\.`.
    ///
    /// For example, the key `audit.permissions.0` names the first item in
    /// `{"audit": {"permissions": [0, 1, 0]}}`.
    pub fn new(key: &str, value: &str) -> Result<Claim> {
        let value_re = regexutil::compile(&format!("^(?:{value})$"))
            .with_context(|| format!("cannot parse value match re={value:?}"))?;
        Ok(Claim { nested_keys: split_nested_claim_key(key), value_re })
    }

    pub(super) fn matches(&self, body: &Body) -> bool {
        let keys = self.nested_keys.as_slice();
        if keys[0] == "scope" {
            // The scope could be both a string and an array of strings.
            return self.value_re.is_match(&body.scope);
        }
        let value = match &body.vm_access_object {
            // The object itself can't match a string.
            Some(_) if keys == ["vm_access"] => return false,
            Some(object) if keys[0] == "vm_access" => object.get_path(&keys[1..]),
            _ => body.all_claims.get_path(keys),
        };
        match value {
            Some(Json::String(s) | Json::Literal(s)) => self.value_re.is_match(s),
            // Nested arrays and objects are skipped.
            Some(Json::Array(items)) => {
                items.iter().any(|v| matches!(v, Json::String(s) | Json::Literal(s) if self.value_re.is_match(s)))
            }
            Some(Json::Null | Json::Object(_)) | None => false,
        }
    }
}

/// Splits `key` at the dots which don't follow a backslash. A leading dot belongs to its key.
fn split_nested_claim_key(key: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut unescaped = String::new();
    let mut rest = key;
    loop {
        let Some((head, tail)) = rest.split_once('.').filter(|(head, _)| !head.is_empty()) else {
            keys.push(unescaped + rest);
            return keys;
        };
        rest = tail;
        if let Some(head) = head.strip_suffix('\\') {
            unescaped.push_str(head);
            unescaped.push('.');
        } else {
            keys.push(std::mem::take(&mut unescaped) + head);
        }
    }
}
