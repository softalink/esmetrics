//! Public keys in PEM format (`key.go`), with the needed parts of `x509.ParsePKIXPublicKey`.
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use esm_util::stringsutil::quote_bytes;

use super::curve::Curve;
use super::der;

/// An RSA public key.
#[derive(Clone, Debug, PartialEq)]
pub struct RsaPublicKey {
    /// The key as an `RSAPublicKey` in DER.
    pub(super) der: Vec<u8>,
    /// The big-endian modulus, without leading zeros.
    modulus: Vec<u8>,
    pub exponent: u64,
}

impl RsaPublicKey {
    /// A key with the big-endian modulus `n`.
    pub(super) fn new(n: &[u8], exponent: u64) -> Self {
        let modulus = der::trim_zeros(n).to_vec();
        let numbers = [der::unsigned_integer(&modulus), der::unsigned_integer(&exponent.to_be_bytes())];
        RsaPublicKey { der: der::sequence(&numbers.concat()), modulus, exponent }
    }

    pub(super) fn modulus_bits(&self) -> usize {
        self.modulus.first().map_or(0, |b| self.modulus.len() * 8 - b.leading_zeros() as usize)
    }
}

/// An ECDSA public key.
#[derive(Clone, Debug, PartialEq)]
pub struct EcdsaPublicKey {
    pub curve: Curve,
    /// The point in the uncompressed form: 4 and both coordinates.
    pub(super) point: Vec<u8>,
}

impl EcdsaPublicKey {
    pub(super) fn coordinates(&self) -> (&[u8], &[u8]) {
        self.point[1..].split_at(self.curve.coordinate_len())
    }
}

/// A public key of any type which Go's `x509` package parses.
#[derive(Clone, Debug, PartialEq)]
pub enum PublicKey {
    Rsa(RsaPublicKey),
    Ecdsa(EcdsaPublicKey),
    /// A type unsuitable for tokens, under its name in Go.
    Other(&'static str),
}

/// Parses a public key in PEM format.
pub fn parse_key(key: &[u8]) -> Result<PublicKey> {
    // A private key given by mistake must not get into the error.
    let shown = || {
        if key.windows(11).any(|w| w == b"PRIVATE KEY") { "\"xxxxx\"".to_owned() } else { quote_bytes(key) }
    };
    let Some(data) = decode_pem(key) else {
        bail!("failed to parse key {}: failed to decode PEM block containing public key", shown());
    };
    parse_pkix_public_key(&data).with_context(|| format!("failed to parse key {}", shown()))
}

/// The content of the first complete PEM block of `data`, like Go's `pem.Decode`.
fn decode_pem(data: &[u8]) -> Option<Vec<u8>> {
    const BEGIN: &[u8] = b"-----BEGIN ";
    const DASHES: &[u8] = b"-----";
    let mut lines = data.split(|&b| b == b'\n').map(|line| line.trim_ascii_end());
    while let Some(line) = lines.next() {
        let Some(kind) = line.strip_prefix(BEGIN).and_then(|l| l.strip_suffix(DASHES)) else { continue };
        let end = [b"-----END ", kind, DASHES].concat();
        let mut body = Vec::new();
        let block = lines.clone();
        for line in block {
            if line == end {
                // Headers such as `Proc-Type: 4,ENCRYPTED` precede the data.
                return base64::engine::general_purpose::STANDARD.decode(&body).ok();
            }
            if !line.contains(&b':') {
                body.extend(line.iter().filter(|b| !b.is_ascii_whitespace()));
            }
        }
    }
    None
}

const OID_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const OID_EC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_DSA: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x38, 0x04, 0x01];
const OID_X25519: &[u8] = &[0x2b, 0x65, 0x6e];
const OID_ED25519: &[u8] = &[0x2b, 0x65, 0x70];
const OID_P224: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x21];
const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_P384: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
const OID_P521: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x23];

fn parse_pkix_public_key(mut data: &[u8]) -> Result<PublicKey> {
    let mut info = der::read(&mut data, der::SEQUENCE)?;
    if !data.is_empty() {
        bail!("x509: trailing data after ASN.1 of public-key");
    }
    let mut algorithm = der::read(&mut info, der::SEQUENCE)?;
    let oid = der::read(&mut algorithm, der::OID)?;
    // The first byte is the number of unused bits.
    let [0, key @ ..] = der::read(&mut info, der::BIT_STRING)? else { bail!("x509: invalid public key") };
    match oid {
        OID_RSA => parse_rsa(key).map(PublicKey::Rsa),
        OID_EC => {
            let curve = der::read(&mut algorithm, der::OID).map_err(|_| anyhow!("x509: invalid ECDSA parameters"))?;
            parse_ecdsa(curve, key).map(PublicKey::Ecdsa)
        }
        OID_ED25519 => Ok(PublicKey::Other("ed25519.PublicKey")),
        OID_X25519 => Ok(PublicKey::Other("*ecdh.PublicKey")),
        OID_DSA => Ok(PublicKey::Other("*dsa.PublicKey")),
        _ => bail!("x509: unknown public key algorithm"),
    }
}

fn parse_rsa(mut key: &[u8]) -> Result<RsaPublicKey> {
    let mut numbers = der::read(&mut key, der::SEQUENCE).map_err(|_| anyhow!("x509: invalid RSA public key"))?;
    let n = der::read_unsigned(&mut numbers).map_err(|_| anyhow!("x509: invalid RSA modulus"))?;
    let e = der::read_unsigned(&mut numbers).map_err(|_| anyhow!("x509: invalid RSA public exponent"))?;
    if n.is_empty() {
        bail!("x509: RSA modulus is not a positive number");
    }
    if e.is_empty() || e.len() > 8 {
        bail!("x509: RSA public exponent is not a positive number");
    }
    Ok(RsaPublicKey::new(n, e.iter().fold(0, |v, &b| v << 8 | u64::from(b))))
}

fn parse_ecdsa(curve: &[u8], point: &[u8]) -> Result<EcdsaPublicKey> {
    let curve = match curve {
        OID_P224 => Curve::P224,
        OID_P256 => Curve::P256,
        OID_P384 => Curve::P384,
        OID_P521 => Curve::P521,
        _ => bail!("x509: unsupported elliptic curve"),
    };
    let invalid = || anyhow!("x509: failed to unmarshal elliptic curve point");
    let [4, coordinates @ ..] = point else { return Err(invalid()) };
    let len = curve.coordinate_len();
    if coordinates.len() != 2 * len {
        return Err(invalid());
    }
    // No token can use a P-224 key, so its point isn't checked.
    let (x, y) = coordinates.split_at(len);
    if curve != Curve::P224 && !curve.contains(x, y) {
        return Err(invalid());
    }
    Ok(EcdsaPublicKey { curve, point: point.to_vec() })
}

#[cfg(test)]
mod tests;
