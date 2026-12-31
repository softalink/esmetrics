//! Verification of signatures: `algo.go`, `algo_rs.go`, `algo_ps.go` and `algo_es.go`.
use std::fmt;

use anyhow::{Result, bail};
use rustls::pki_types::{AlgorithmIdentifier, SignatureVerificationAlgorithm, alg_id};
use sha2::Digest;

use super::curve::{Curve, verify_p521};
use super::der;
use super::key::{EcdsaPublicKey, PublicKey, RsaPublicKey};

/// The algorithms for signing tokens which are supported here.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Algorithm {
    Rs256,
    Rs384,
    Rs512,
    Es256,
    Es384,
    Es512,
    Ps256,
    Ps384,
    Ps512,
}

pub(super) const RSA_ALGS: [Algorithm; 3] = [Algorithm::Rs256, Algorithm::Rs384, Algorithm::Rs512];
pub(super) const PS_ALGS: [Algorithm; 3] = [Algorithm::Ps256, Algorithm::Ps384, Algorithm::Ps512];

/// What `ring` accepts. RFC 7518 requires at least 2048 bits too.
const RSA_MODULUS_BITS: std::ops::RangeInclusive<usize> = 2048..=8192;

impl Algorithm {
    pub fn as_str(self) -> &'static str {
        match self {
            Algorithm::Rs256 => "RS256",
            Algorithm::Rs384 => "RS384",
            Algorithm::Rs512 => "RS512",
            Algorithm::Es256 => "ES256",
            Algorithm::Es384 => "ES384",
            Algorithm::Es512 => "ES512",
            Algorithm::Ps256 => "PS256",
            Algorithm::Ps384 => "PS384",
            Algorithm::Ps512 => "PS512",
        }
    }

    /// The only algorithm for keys of `curve`.
    pub(super) fn for_curve(curve: Curve) -> Option<Self> {
        match curve {
            Curve::P224 => None,
            Curve::P256 => Some(Algorithm::Es256),
            Curve::P384 => Some(Algorithm::Es384),
            Curve::P521 => Some(Algorithm::Es512),
        }
    }

    /// The identifiers of the key type and of the signature algorithm.
    fn ids(self) -> Option<(AlgorithmIdentifier, AlgorithmIdentifier)> {
        Some(match self {
            Algorithm::Rs256 => (alg_id::RSA_ENCRYPTION, alg_id::RSA_PKCS1_SHA256),
            Algorithm::Rs384 => (alg_id::RSA_ENCRYPTION, alg_id::RSA_PKCS1_SHA384),
            Algorithm::Rs512 => (alg_id::RSA_ENCRYPTION, alg_id::RSA_PKCS1_SHA512),
            Algorithm::Ps256 => (alg_id::RSA_ENCRYPTION, alg_id::RSA_PSS_SHA256),
            Algorithm::Ps384 => (alg_id::RSA_ENCRYPTION, alg_id::RSA_PSS_SHA384),
            Algorithm::Ps512 => (alg_id::RSA_ENCRYPTION, alg_id::RSA_PSS_SHA512),
            Algorithm::Es256 => (alg_id::ECDSA_P256, alg_id::ECDSA_SHA256),
            Algorithm::Es384 => (alg_id::ECDSA_P384, alg_id::ECDSA_SHA384),
            Algorithm::Es512 => return None,
        })
    }

    /// The implementation in the crypto provider of TLS; it has none for ES512.
    fn provided(self) -> Option<&'static dyn SignatureVerificationAlgorithm> {
        let (key_id, signature_id) = self.ids()?;
        let algorithms = esm_http::tls::provider().signature_verification_algorithms.all;
        algorithms.iter().copied().find(|a| a.public_key_alg_id() == key_id && a.signature_alg_id() == signature_id)
    }
}

impl fmt::Display for Algorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Checks the signatures of one key with one algorithm.
#[derive(Debug)]
pub(super) struct Verifier {
    pub key: PublicKey,
    pub alg: Algorithm,
    pub kid: String,
    /// `None` for ES512.
    provided: Option<&'static dyn SignatureVerificationAlgorithm>,
}

impl Verifier {
    pub fn for_rsa(alg: Algorithm, key: &RsaPublicKey, kid: &str) -> Result<Self> {
        let bits = key.modulus_bits();
        if !RSA_MODULUS_BITS.contains(&bits) {
            bail!("RSA keys of {bits} bits aren't supported; they must have 2048 to 8192 bits");
        }
        Self::new(alg, PublicKey::Rsa(key.clone()), kid)
    }

    pub fn for_ecdsa(alg: Algorithm, key: &EcdsaPublicKey, kid: &str) -> Result<Self> {
        Self::new(alg, PublicKey::Ecdsa(key.clone()), kid)
    }

    fn new(alg: Algorithm, key: PublicKey, kid: &str) -> Result<Self> {
        let provided = alg.provided();
        if provided.is_none() && alg != Algorithm::Es512 {
            bail!("algorithm is not supported");
        }
        Ok(Verifier { key, alg, kid: kid.to_owned(), provided })
    }

    /// Whether `signature` is a valid signature of `payload`.
    pub fn verify(&self, payload: &[u8], signature: &[u8]) -> bool {
        match &self.key {
            PublicKey::Rsa(key) => self.verify_provided(&key.der, payload, signature),
            PublicKey::Ecdsa(key) => self.verify_ecdsa(key, payload, signature),
            PublicKey::Other(_) => false,
        }
    }

    fn verify_provided(&self, key: &[u8], payload: &[u8], signature: &[u8]) -> bool {
        self.provided.is_some_and(|a| a.verify_signature(key, payload, signature).is_ok())
    }

    /// The signature of a token is the concatenation of `r` and `s`.
    fn verify_ecdsa(&self, key: &EcdsaPublicKey, payload: &[u8], signature: &[u8]) -> bool {
        let len = key.curve.coordinate_len();
        if signature.len() != 2 * len {
            return false;
        }
        let (r, s) = signature.split_at(len);
        if key.curve == Curve::P521 {
            let digest: [u8; 64] = sha2::Sha512::digest(payload).into();
            let (x, y) = key.coordinates();
            return verify_p521(x, y, &digest, r, s);
        }
        let der = der::sequence(&[der::unsigned_integer(r), der::unsigned_integer(s)].concat());
        self.verify_provided(&key.point, payload, &der)
    }
}
