//! `jwks.go`: JSON Web Key Sets.
use anyhow::{Context, Result, anyhow, bail};
use esm_runtime::warnf;
use serde_json::Value;

use super::algo::{Algorithm, PS_ALGS, RSA_ALGS, Verifier};
use super::curve::Curve;
use super::decode_b64_url;
use super::der::trim_zeros;
use super::key::{EcdsaPublicKey, RsaPublicKey};
use super::verifier_pool::{VerifierPool, all_rsa_verifiers};

/// A key; see <https://www.rfc-editor.org/rfc/rfc7517>.
#[derive(Debug)]
struct Jwk {
    kty: String,
    alg: String,
    key_use: String,
    kid: String,
    // RSA keys contents
    e: String,
    n: String,
    // EC keys contents
    crv: String,
    x: String,
    y: String,
}

fn json_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

impl Jwk {
    fn from_json(v: &Value) -> Result<Self> {
        if !v.is_object() && !v.is_null() {
            bail!("json: cannot unmarshal {} into Go struct field jwksResponse.keys of type jwt.jwk", json_type(v));
        }
        let field = |name: &str| match v.get(name) {
            None | Some(Value::Null) => Ok(String::new()),
            Some(Value::String(s)) => Ok(s.clone()),
            Some(other) => Err(anyhow!(
                "json: cannot unmarshal {} into Go struct field jwk.keys.{name} of type string",
                json_type(other)
            )),
        };
        Ok(Jwk {
            kty: field("kty")?,
            alg: field("alg")?,
            key_use: field("use")?,
            kid: field("kid")?,
            e: field("e")?,
            n: field("n")?,
            crv: field("crv")?,
            x: field("x")?,
            y: field("y")?,
        })
    }

    fn rsa_public_key(&self) -> Result<RsaPublicKey> {
        if self.e.is_empty() || self.n.is_empty() {
            bail!("missing e or n");
        }
        let e = decode_b64_url(&self.e).context("cannot decode e")?;
        let e = trim_zeros(&e);
        // It must be a positive int64.
        if e.is_empty() || e.len() > 8 || e.len() == 8 && e[0] & 0x80 != 0 {
            bail!("invalid exponent");
        }
        let exponent = e.iter().fold(0, |v, &b| v << 8 | u64::from(b));
        let n = decode_b64_url(&self.n).context("cannot decode n")?;
        Ok(RsaPublicKey::new(&n, exponent))
    }

    fn ec_public_key(&self) -> Result<(EcdsaPublicKey, Algorithm)> {
        let (curve, alg) = match self.crv.as_str() {
            "P-256" => (Curve::P256, Algorithm::Es256),
            "P-384" => (Curve::P384, Algorithm::Es384),
            "P-521" => (Curve::P521, Algorithm::Es512),
            crv => bail!("unsupported crv={crv:?}; supported: P-256, P-384, P-521"),
        };
        if self.x.is_empty() || self.y.is_empty() {
            bail!("missing x or y");
        }
        let x = decode_b64_url(&self.x).context("cannot decode x")?;
        let y = decode_b64_url(&self.y).context("cannot decode y")?;
        if !curve.contains(&x, &y) {
            bail!("x,y are not on curve {}", self.crv);
        }
        // Numbers on the curve fit the length of a coordinate.
        let mut point = vec![4];
        for v in [trim_zeros(&x), trim_zeros(&y)] {
            point.resize(point.len() + curve.coordinate_len().saturating_sub(v.len()), 0);
            point.extend_from_slice(v);
        }
        Ok((EcdsaPublicKey { curve, point }, alg))
    }

    /// Adds the verifiers of an RSA key to `vs`.
    fn add_rsa(&self, vs: &mut Vec<Verifier>) -> Result<()> {
        let key = match self.rsa_public_key() {
            Ok(key) => key,
            Err(err) => {
                warnf!("skipping JWKS RSA key kid={}: {:#}", self.kid, err);
                return Ok(());
            }
        };
        if self.alg.is_empty() {
            match all_rsa_verifiers(&key, &self.kid) {
                Ok(all) => vs.extend(all),
                Err(err) => warnf!("skipping JWKS RSA key kid={}: {:#}", self.kid, err),
            }
            return Ok(());
        }
        if let Some(&alg) = RSA_ALGS.iter().chain(&PS_ALGS).find(|a| a.as_str() == self.alg) {
            match Verifier::for_rsa(alg, &key, &self.kid) {
                Ok(v) => vs.push(v),
                Err(err) => warnf!("skipping JWKS RSA key kid={}: {:#}", self.kid, err),
            }
            return Ok(());
        }
        if self.key_use == "sig" {
            let list = |algs: [Algorithm; 3]| format!("[{}]", algs.map(Algorithm::as_str).join(" "));
            bail!(
                "jwks key with use=sig has unsupported alg {}; supported {}, {}",
                self.alg,
                list(RSA_ALGS),
                list(PS_ALGS)
            );
        }
        warnf!("skipping JWKS RSA key kid={} with unsupported alg={}", self.kid, self.alg);
        Ok(())
    }

    /// Adds the verifier of an EC key to `vs`.
    fn add_ec(&self, vs: &mut Vec<Verifier>) -> Result<()> {
        let (key, alg) = match self.ec_public_key() {
            Ok(v) => v,
            Err(err) => {
                warnf!("skipping JWKS EC key kid={}: {:#}", self.kid, err);
                return Ok(());
            }
        };
        if !self.alg.is_empty() && self.alg != alg.as_str() {
            if self.key_use == "sig" {
                bail!("jwk with use=sig has alg {} that does not match curve {}", self.alg, self.crv);
            }
            warnf!("skipping JWKS EC key kid={}: alg={} does not match curve={}", self.kid, self.alg, self.crv);
            return Ok(());
        }
        let v = Verifier::for_ecdsa(alg, &key, &self.kid)
            .with_context(|| format!("failed to create ES verifier for algorithm {alg}"))?;
        vs.push(v);
        Ok(())
    }
}

/// Parses a JSON Web Key Set and returns a pool with the verifiers of its keys.
///
/// An RSA key without `alg` gets a verifier for every supported algorithm. The curve of an EC key
/// determines its algorithm. Keys of other types and invalid ones are skipped.
///
/// The returned pool picks the keys by the `kid` of a token; it tries all of them if a token has none.
pub fn parse_jwks(data: &[u8]) -> Result<VerifierPool> {
    let response: Value = serde_json::from_slice(data)?;
    if !response.is_object() && !response.is_null() {
        bail!("json: cannot unmarshal {} into Go value of type jwt.jwksResponse", json_type(&response));
    }
    let keys = match response.get("keys") {
        None | Some(Value::Null) => &[][..],
        Some(Value::Array(keys)) => keys,
        Some(other) => {
            bail!(
                "json: cannot unmarshal {} into Go struct field jwksResponse.keys of type []jwt.jwk",
                json_type(other)
            )
        }
    };
    let mut vs = Vec::with_capacity(keys.len());
    for key in keys {
        let key = Jwk::from_json(key)?;
        // Skip non-signature keys
        // see https://datatracker.ietf.org/doc/html/rfc7517#section-4.2
        if !key.key_use.is_empty() && key.key_use != "sig" {
            continue;
        }
        match key.kty.as_str() {
            "RSA" => key.add_rsa(&mut vs)?,
            "EC" => key.add_ec(&mut vs)?,
            // Unsupported key types should be ignored, see https://www.rfc-editor.org/rfc/rfc7517#section-5
            kty => warnf!("skipping JWKS key kid={} with unsupported kty={}; supported: RSA, EC", key.kid, kty),
        }
    }
    Ok(VerifierPool { vs, match_kid: true })
}

#[cfg(test)]
mod tests;
