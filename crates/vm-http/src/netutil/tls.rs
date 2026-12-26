//! Server TLS config, `lib/netutil/tls.go`.
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use parking_lot::Mutex;
use rustls::ServerConfig;
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use vm_runtime::clock;

use crate::tls::{VERSION_TLS10, VERSION_TLS11, VERSION_TLS12, VERSION_TLS13, load_x509_key_pair};

/// Go's `tls.CipherSuites()`: the suites without known security issues.
const CIPHER_SUITES: [(u16, &str); 13] = [
    (0x1301, "TLS_AES_128_GCM_SHA256"),
    (0x1302, "TLS_AES_256_GCM_SHA384"),
    (0x1303, "TLS_CHACHA20_POLY1305_SHA256"),
    (0xc009, "TLS_ECDHE_ECDSA_WITH_AES_128_CBC_SHA"),
    (0xc00a, "TLS_ECDHE_ECDSA_WITH_AES_256_CBC_SHA"),
    (0xc013, "TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA"),
    (0xc014, "TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA"),
    (0xc02b, "TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256"),
    (0xc02c, "TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384"),
    (0xc02f, "TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256"),
    (0xc030, "TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384"),
    (0xcca8, "TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256"),
    (0xcca9, "TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256"),
];

/// Returns the server config for the certificate files, which are re-read every second.
pub fn get_server_tls_config(
    cert_file: &str,
    key_file: &str,
    min_version: &str,
    cipher_suites: &[String],
) -> Result<Arc<ServerConfig>> {
    load_x509_key_pair(cert_file, key_file).context("cannot load TLS certificate and key files")?;
    let version = parse_tls_version(min_version).with_context(|| {
        format!(
            "cannot use TLS min version from tlsMinVersion={min_version:?}. Supported TLS versions (TLS10, TLS11, TLS12, TLS13)"
        )
    })?;
    let ids = cipher_suites_from_names(cipher_suites)
        .with_context(|| format!("cannot use TLS cipher suites from tlsCipherSuites={cipher_suites:?}"))?;
    let mut provider = (*crate::tls::provider()).clone();
    if !ids.is_empty() {
        // As in Go, the list doesn't restrict TLS 1.3.
        provider.cipher_suites.retain(|s| s.tls13().is_some() || ids.contains(&u16::from(s.suite())));
    }
    let resolver =
        ReloadingCert { cert_file: cert_file.to_owned(), key_file: key_file.to_owned(), cached: Mutex::default() };
    let mut config = ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(crate::tls::protocol_versions(version))
        .map_err(|e| anyhow!("cannot initialize TLS config: {e}"))?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(resolver));
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

#[derive(Debug)]
struct ReloadingCert {
    cert_file: String,
    key_file: String,
    cached: Mutex<Option<(u64, Arc<CertifiedKey>)>>,
}

impl ResolvesServerCert for ReloadingCert {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let mut cached = self.cached.lock();
        let now = clock::now_secs();
        if let Some((deadline, key)) = cached.as_ref()
            && now <= *deadline
        {
            return Some(Arc::clone(key));
        }
        match load_x509_key_pair(&self.cert_file, &self.key_file) {
            Ok(key) => {
                let key = Arc::new(key);
                *cached = Some((now + 1, Arc::clone(&key)));
                Some(key)
            }
            Err(err) => {
                vm_runtime::errorf!(
                    "cannot load TLS cert from certFile={:?}, keyFile={:?}: {err:#}",
                    self.cert_file,
                    self.key_file
                );
                None
            }
        }
    }
}

fn cipher_suites_from_names(names: &[String]) -> Result<Vec<u16>> {
    names
        .iter()
        .map(|name| {
            if let Some((id, _)) = CIPHER_SUITES.iter().find(|(_, n)| n.eq_ignore_ascii_case(name)) {
                return Ok(*id);
            }
            // Try searching by ID.
            let id = match name.strip_prefix("0x").or_else(|| name.strip_prefix("0X")) {
                Some(hex) => u16::from_str_radix(hex, 16).ok(),
                None => name.parse().ok(),
            };
            match id {
                Some(id) if CIPHER_SUITES.iter().any(|(i, _)| *i == id) => Ok(id),
                _ => bail!("unsupported TLS cipher suite name: {name}"),
            }
        })
        .collect()
}

/// Returns the TLS version of `s`; 0 means the default.
pub fn parse_tls_version(s: &str) -> Result<u16> {
    match s.to_uppercase().as_str() {
        "" => Ok(0),
        "TLS13" => Ok(VERSION_TLS13),
        "TLS12" => Ok(VERSION_TLS12),
        "TLS11" => Ok(VERSION_TLS11),
        "TLS10" => Ok(VERSION_TLS10),
        _ => bail!("unsupported TLS version {s:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn cipher_suites_from_names_succes() {
        let f = |suites: &[&str], expected: &[u16]| {
            assert_eq!(cipher_suites_from_names(&names(suites)).unwrap(), expected, "{suites:?}");
        };
        // Empty ciphersuites
        f(&[], &[]);
        // Supported ciphersuites uppercase
        f(&["TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA", "TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA"], &[0xc013, 0xc014]);
        // Supported ciphersuites lowercase
        f(&["tls_ecdhe_rsa_with_aes_128_cbc_sha", "tls_ecdhe_rsa_with_aes_256_cbc_sha"], &[0xc013, 0xc014]);
        // Correct ciphersuites via numbers
        f(&["0xC013", "0xC014"], &[0xc013, 0xc014]);
        f(&["0xc013", "0xc014"], &[0xc013, 0xc014]);
    }

    #[test]
    fn cipher_suites_from_names_failure() {
        let f = |suites: &[&str]| assert!(cipher_suites_from_names(&names(suites)).is_err(), "{suites:?}");
        // wrong ciphersuite
        f(&["non-existing-ciphersuite"]);
        f(&["23432"]);
        f(&["2343223432423"]);
        // insecure ciphersuites
        f(&["TLS_ECDHE_ECDSA_WITH_RC4_128_SHA", "TLS_ECDHE_RSA_WITH_RC4_128_SHA"]);
        // insecure ciphersuite numbers
        f(&["0x0005", "0x000a"]);
    }

    #[test]
    fn parse_tls_version_success() {
        let f = |s: &str, want: u16| assert_eq!(parse_tls_version(s).unwrap(), want, "{s:?}");
        // lowercase tlsName
        f("tls10", VERSION_TLS10);
        f("tls11", VERSION_TLS11);
        f("tls12", VERSION_TLS12);
        f("tls13", VERSION_TLS13);
        // uppercase tlsName
        f("TLS10", VERSION_TLS10);
        f("TLS11", VERSION_TLS11);
        f("TLS12", VERSION_TLS12);
        f("TLS13", VERSION_TLS13);
        // empty tlsName
        f("", 0);
    }

    #[test]
    fn parse_tls_version_failure() {
        let f = |s: &str| assert!(parse_tls_version(s).is_err(), "{s:?}");
        // incorrect tlsName
        f("123");
        // incorrect tlsName with correct prefix
        f("TLS1");
        // incorrect tls version in tlsName
        f("TLS14");
    }

    #[test]
    fn get_server_tls_config() {
        let dir = tempfile::tempdir().unwrap();
        let crt = dir.path().join("test.crt").display().to_string();
        let key = dir.path().join("test.key").display().to_string();
        std::fs::write(&crt, include_str!("testdata_test.crt")).unwrap();
        std::fs::write(&key, include_str!("testdata_test.key")).unwrap();
        let f = |cert_file: &str, key_file: &str, expect_err: bool| {
            let result = super::get_server_tls_config(cert_file, key_file, "", &[]);
            assert_eq!(result.is_err(), expect_err, "{:?}", result.err());
        };
        // check cert file not exist
        f("/a", &key, true);
        // check key file not exist
        f(&crt, "/b", true);
        // cert file and key file all exist
        f(&crt, &key, false);
    }
}
