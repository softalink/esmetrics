//! `verifier_pool.go`: checks tokens with a set of keys.
use anyhow::{Context, Result, anyhow, bail};

use super::Token;
use super::algo::{Algorithm, PS_ALGS, RSA_ALGS, Verifier};
use super::key::{PublicKey, RsaPublicKey};

/// Why [`VerifierPool::verify`] rejected a token.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VerifyError {
    VerificationFailed,
    AlgorithmNotSupported,
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            VerifyError::VerificationFailed => "failed to verify token signature",
            VerifyError::AlgorithmNotSupported => {
                "signature algorithm verification not supported, supported algorithms: RS256, RS384, RS512, PS256, PS384, PS512, ES256, ES384, ES512"
            }
        })
    }
}

impl std::error::Error for VerifyError {}

/// A pool of verifiers for different algorithms.
#[derive(Debug)]
pub struct VerifierPool {
    pub(super) vs: Vec<Verifier>,
    pub(super) match_kid: bool,
}

/// The verifiers of `key` for all the algorithms with RSA keys.
pub(super) fn all_rsa_verifiers(key: &RsaPublicKey, kid: &str) -> Result<Vec<Verifier>> {
    let rs = RSA_ALGS.map(|alg| (alg, "RSA"));
    let ps = PS_ALGS.map(|alg| (alg, "RSA-PSS"));
    let algs = rs.into_iter().chain(ps);
    algs.map(|(alg, kind)| {
        Verifier::for_rsa(alg, key, kid)
            .with_context(|| format!("failed to create {kind} verifier for algorithm {alg}"))
    })
    .collect()
}

impl VerifierPool {
    /// Creates a pool for a set of keys, whose ids aren't known.
    pub fn new(keys: &[PublicKey]) -> Result<Self> {
        let mut vs = Vec::with_capacity(keys.len());
        for key in keys {
            match key {
                PublicKey::Rsa(k) => vs.extend(all_rsa_verifiers(k, "")?),
                PublicKey::Ecdsa(k) => {
                    let alg = Algorithm::for_curve(k.curve)
                        .ok_or_else(|| anyhow!("failed to create ECDSA verifier: unsupported key"))?;
                    let v = Verifier::for_ecdsa(alg, k, "")
                        .with_context(|| format!("failed to create ES verifier for algorithm {alg}"))?;
                    vs.push(v);
                }
                PublicKey::Other(name) => bail!("unknown key type: {name}"),
            }
        }
        Ok(VerifierPool { vs, match_kid: false })
    }

    /// Verifies the signature of `token` with the keys of the pool.
    pub fn verify(&self, token: &Token) -> Result<(), VerifyError> {
        if token.header.alg.is_empty() {
            return Err(VerifyError::AlgorithmNotSupported);
        }
        let match_kid = self.match_kid && !token.header.kid.is_empty();
        for v in self.vs.iter().filter(|v| v.alg.as_str() == token.header.alg) {
            if match_kid && v.kid != token.header.kid {
                continue;
            }
            if v.verify(&token.payload, &token.signature) {
                return Ok(());
            }
            if match_kid {
                break;
            }
        }
        Err(VerifyError::VerificationFailed)
    }
}

#[cfg(test)]
mod tests;
