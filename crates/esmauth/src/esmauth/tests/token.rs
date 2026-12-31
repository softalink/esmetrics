//! Signed tokens for tests: `testing.go`.
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use esm_auth_lib::jwt::{VerifierPool, parse_key};
use rustls::SignatureScheme;
use rustls::sign::SigningKey;
use serde_json::{Value, json};
use std::sync::Arc;

/// An RSA key pair with 2048 bits, made by the Go toolchain. `ring` can't generate RSA keys.
const PRIVATE_KEY: &str = include_str!("testdata/rsa_private_key.pem");
const PUBLIC_KEY: &str = include_str!("testdata/rsa_public_key.pem");
/// The modulus of the key in base64url.
const MODULUS: &str = include_str!("testdata/rsa_modulus.txt");

/// Signs tokens with an RSA key.
pub(in super::super) struct TokenTester {
    key: Arc<dyn SigningKey>,
    pub public_key_pem: &'static str,
}

impl TokenTester {
    pub fn new() -> Self {
        let key = rustls_pemfile::private_key(&mut PRIVATE_KEY.as_bytes()).unwrap().unwrap();
        let key = esm_http::tls::provider().key_provider.load_private_key(key).unwrap();
        TokenTester { key, public_key_pem: PUBLIC_KEY }
    }

    pub fn verifier_pool(&self) -> VerifierPool {
        VerifierPool::new(&[parse_key(PUBLIC_KEY.as_bytes()).unwrap()]).unwrap()
    }

    /// A JSON Web Key Set with the public key.
    pub fn jwks(&self, kid: &str) -> String {
        json!({"keys": [{"kty": "RSA", "kid": kid, "n": MODULUS.trim(), "e": "AQAB"}]}).to_string()
    }

    /// The public key as Go's `%q` shows it.
    pub fn quoted_public_key(&self) -> String {
        format!("{PUBLIC_KEY:?}")
    }

    pub fn token(&self, body: &Value, is_valid: bool) -> String {
        self.token_with_header(&json!({}), body, is_valid)
    }

    /// The fields of `extra_header` override the default ones.
    pub fn token_with_header(&self, extra_header: &Value, body: &Value, is_valid: bool) -> String {
        let mut header = json!({"alg": "RS256", "typ": "JWT"});
        for (k, v) in extra_header.as_object().unwrap() {
            header[k] = v.clone();
        }
        let encode = |v: &Value| URL_SAFE_NO_PAD.encode(v.to_string());
        let payload = format!("{}.{}", encode(&header), encode(body));
        let signature = if is_valid {
            let signer = self.key.choose_scheme(&[SignatureScheme::RSA_PKCS1_SHA256]).unwrap();
            signer.sign(payload.as_bytes()).unwrap()
        } else {
            b"invalid_signature".to_vec()
        };
        format!("{payload}.{}", URL_SAFE_NO_PAD.encode(signature))
    }
}
