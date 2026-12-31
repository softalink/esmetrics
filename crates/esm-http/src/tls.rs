//! TLS over rustls, with the fields of Go's `tls.Config` which the callers use.
use std::io::{self, Read, Write};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use esm_runtime::os::RawFd;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{ResolvesClientCert, WebPkiServerVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::sign::CertifiedKey;
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore, SignatureScheme};

use crate::netutil::Stream;

pub const VERSION_TLS10: u16 = 0x0301;
pub const VERSION_TLS11: u16 = 0x0302;
pub const VERSION_TLS12: u16 = 0x0303;
pub const VERSION_TLS13: u16 = 0x0304;

/// The crypto provider of all the TLS connections.
pub fn provider() -> Arc<CryptoProvider> {
    // rustls deprecates ring for lacking post-quantum key exchange; it is the only provider vendored.
    #[allow(deprecated)]
    static PROVIDER: LazyLock<Arc<CryptoProvider>> =
        LazyLock::new(|| Arc::new(rustls::crypto::ring::default_provider()));
    Arc::clone(&PROVIDER)
}

/// The protocol versions allowed by `min_version`; rustls has nothing below TLS 1.2.
pub(crate) fn protocol_versions(min_version: u16) -> &'static [&'static rustls::SupportedProtocolVersion] {
    static TLS13: &[&rustls::SupportedProtocolVersion] = &[&rustls::version::TLS13];
    static ALL: &[&rustls::SupportedProtocolVersion] = &[&rustls::version::TLS13, &rustls::version::TLS12];
    if min_version >= VERSION_TLS13 { TLS13 } else { ALL }
}

/// Returns the warning for a minimum version which is accepted for compatibility with Go, but isn't implemented.
pub(crate) fn unsupported_version_warning(min_version: u16) -> Option<&'static str> {
    let is_unsupported = min_version != 0 && min_version < VERSION_TLS12;
    is_unsupported.then_some("TLS 1.0 and TLS 1.1 aren't supported; using TLS 1.2 as the minimum version")
}

/// Parses a PEM certificate chain and its key, checking that they match (`tls.X509KeyPair`).
pub fn x509_key_pair(cert_pem: &[u8], key_pem: &[u8]) -> Result<CertifiedKey> {
    let certs = pem_certificates(cert_pem);
    if certs.is_empty() {
        bail!("tls: failed to find any PEM data in certificate input");
    }
    let key = rustls_pemfile::private_key(&mut &key_pem[..])
        .context("tls: failed to parse private key")?
        .ok_or_else(|| anyhow!("tls: failed to find any PEM data in key input"))?;
    CertifiedKey::from_der(certs, key, &provider()).map_err(|e| anyhow!("tls: {e}"))
}

/// Like [`x509_key_pair`], reading the files.
pub fn load_x509_key_pair(cert_file: &str, key_file: &str) -> Result<CertifiedKey> {
    let cert = std::fs::read(cert_file).with_context(|| format!("open {cert_file}"))?;
    let key = std::fs::read(key_file).with_context(|| format!("open {key_file}"))?;
    x509_key_pair(&cert, &key)
}

fn pem_certificates(pem: &[u8]) -> Vec<CertificateDer<'static>> {
    rustls_pemfile::certs(&mut &pem[..]).filter_map(Result::ok).collect()
}

/// A set of root certificates.
#[derive(PartialEq, Debug)]
pub struct CertPool {
    certs: Certs,
}

impl CertPool {
    /// Returns `None` if `pem` holds no certificate.
    pub fn from_pem(pem: &[u8]) -> Option<CertPool> {
        let certs = pem_certificates(pem);
        let mut probe = RootCertStore::empty();
        let (added, _) = probe.add_parsable_certificates(certs.iter().cloned());
        (added > 0).then(|| CertPool { certs: Arc::new(certs) })
    }

    fn store(&self) -> RootCertStore {
        let mut store = RootCertStore::empty();
        store.add_parsable_certificates(self.certs.iter().cloned());
        store
    }
}

type Certs = Arc<Vec<CertificateDer<'static>>>;

fn system_roots() -> (Arc<RootCertStore>, Certs) {
    static ROOTS: LazyLock<(Arc<RootCertStore>, Certs)> = LazyLock::new(|| {
        let certs = rustls_native_certs::load_native_certs().certs;
        let mut store = RootCertStore::empty();
        store.add_parsable_certificates(certs.iter().cloned());
        (Arc::new(store), Arc::new(certs))
    });
    (Arc::clone(&ROOTS.0), Arc::clone(&ROOTS.1))
}

/// Returns the client certificate to present.
pub type GetClientCertificate = Arc<dyn Fn() -> Result<Arc<CertifiedKey>> + Send + Sync>;

/// The client side of Go's `tls.Config`.
#[derive(Default)]
pub struct TlsConfig {
    /// `None` means the system roots.
    pub root_cas: Option<Arc<CertPool>>,
    /// Overrides the name taken from the address.
    pub server_name: String,
    pub insecure_skip_verify: bool,
    /// 0 means the default.
    pub min_version: u16,
    pub get_client_certificate: Option<GetClientCertificate>,
    /// Private, so that other modules build the struct from `default` and field assignments.
    built: OnceLock<std::result::Result<Arc<ClientConfig>, String>>,
}

impl Clone for TlsConfig {
    fn clone(&self) -> Self {
        Self {
            root_cas: self.root_cas.clone(),
            server_name: self.server_name.clone(),
            insecure_skip_verify: self.insecure_skip_verify,
            min_version: self.min_version,
            get_client_certificate: self.get_client_certificate.clone(),
            built: OnceLock::new(),
        }
    }
}

impl std::fmt::Debug for TlsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsConfig")
            .field("server_name", &self.server_name)
            .field("insecure_skip_verify", &self.insecure_skip_verify)
            .field("min_version", &self.min_version)
            .finish_non_exhaustive()
    }
}

impl TlsConfig {
    /// The rustls configuration, built on the first use. The fields must not change afterwards.
    pub fn client_config(&self) -> Result<Arc<ClientConfig>> {
        let built = self.built.get_or_init(|| self.build().map_err(|e| format!("{e:#}")));
        built.clone().map_err(|e| anyhow!(e))
    }

    fn build(&self) -> Result<Arc<ClientConfig>> {
        let builder = ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(protocol_versions(self.min_version))?;
        let builder = if self.insecure_skip_verify {
            builder.dangerous().with_custom_certificate_verifier(Arc::new(NoVerifier))
        } else {
            let (roots, certs) = match &self.root_cas {
                Some(pool) => (Arc::new(pool.store()), Arc::clone(&pool.certs)),
                None => system_roots(),
            };
            let webpki = WebPkiServerVerifier::builder_with_provider(roots, provider()).build()?;
            builder.dangerous().with_custom_certificate_verifier(Arc::new(PinnedCa { webpki, certs }))
        };
        let config = match &self.get_client_certificate {
            Some(f) => builder.with_client_cert_resolver(Arc::new(ClientCert(Arc::clone(f)))),
            None => builder.with_no_client_auth(),
        };
        Ok(Arc::new(config))
    }

    /// Starts TLS over `stream`. The handshake happens on the first read or write.
    pub fn connect<S: Stream>(&self, stream: S, host: &str) -> io::Result<ClientStream<S>> {
        let name = if self.server_name.is_empty() { host } else { &self.server_name };
        let name = ServerName::try_from(name.to_owned()).map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidInput, format!("tls: invalid server name {name:?}: {e}"))
        })?;
        let other = |e: String| io::Error::new(io::ErrorKind::InvalidData, format!("tls: {e}"));
        // A certificate which can't be loaded fails the connection, as in Go.
        if let Some(f) = &self.get_client_certificate {
            f().map_err(|e| other(format!("{e:#}")))?;
        }
        let config = self.client_config().map_err(|e| other(format!("{e:#}")))?;
        let conn = ClientConnection::new(config, name).map_err(|e| other(e.to_string()))?;
        Ok(TlsStream(rustls::StreamOwned::new(conn, stream)))
    }
}

struct ClientCert(GetClientCertificate);

impl std::fmt::Debug for ClientCert {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ClientCert")
    }
}

impl ResolvesClientCert for ClientCert {
    fn resolve(&self, _: &[&[u8]], _: &[SignatureScheme]) -> Option<Arc<CertifiedKey>> {
        (self.0)().map_err(|e| esm_runtime::errorf!("cannot load TLS client certificate: {e:#}")).ok()
    }

    fn has_certs(&self) -> bool {
        true
    }
}

/// webpki, unlike Go, refuses a CA certificate as the server certificate, which is what
/// `openssl req -x509` makes. Such a certificate is accepted if it is one of the roots itself.
#[derive(Debug)]
struct PinnedCa {
    webpki: Arc<WebPkiServerVerifier>,
    certs: Certs,
}

impl ServerCertVerifier for PinnedCa {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        let result = self.webpki.verify_server_cert(end_entity, intermediates, server_name, ocsp, now);
        match result {
            // webpki checks the validity period before this, so only the name is left to check.
            // Its error type isn't exported by rustls, hence the comparison by name.
            Err(e) if self.certs.contains(end_entity) && format!("{e:?}").contains("CaUsedAsEndEntity") => {
                rustls::client::verify_server_name(&ParsedCertificate::try_from(end_entity)?, server_name)?;
                Ok(ServerCertVerified::assertion())
            }
            result => result,
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.webpki.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.webpki.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.webpki.supported_verify_schemes()
    }

    fn root_hint_subjects(&self) -> Option<&[rustls::DistinguishedName]> {
        self.webpki.root_hint_subjects()
    }
}

#[derive(Debug)]
struct NoVerifier;

impl ServerCertVerifier for NoVerifier {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &provider().signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &provider().signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        provider().signature_verification_algorithms.supported_schemes()
    }
}

const CLOSE_NOTIFY_TIMEOUT: Duration = Duration::from_secs(5);

fn handshake_timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "TLS handshake timeout")
}

/// A TLS connection over `S`.
pub struct TlsStream<C, S: Read + Write>(pub(crate) rustls::StreamOwned<C, S>);

pub type ClientStream<S> = TlsStream<ClientConnection, S>;
pub type ServerStream<S> = TlsStream<rustls::ServerConnection, S>;

impl<C, D, S> Read for TlsStream<C, S>
where
    C: std::ops::DerefMut + std::ops::Deref<Target = rustls::ConnectionCommon<D>>,
    S: Read + Write,
    D: rustls::SideData,
{
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.read(buf) {
            // Many peers close the socket without `close_notify`; Go reports a plain EOF then.
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(0),
            result => result,
        }
    }
}

impl<C, D, S> Write for TlsStream<C, S>
where
    C: std::ops::DerefMut + std::ops::Deref<Target = rustls::ConnectionCommon<D>>,
    S: Read + Write,
    D: rustls::SideData,
{
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl<C, D, S> Stream for TlsStream<C, S>
where
    C: std::ops::DerefMut + std::ops::Deref<Target = rustls::ConnectionCommon<D>> + Send,
    S: Stream,
    D: rustls::SideData,
{
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.0.sock.set_read_timeout(timeout)
    }
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.0.sock.set_write_timeout(timeout)
    }
    fn raw_fd(&self) -> RawFd {
        self.0.sock.raw_fd()
    }

    fn handshake(&mut self, deadline: Instant) -> io::Result<()> {
        self.0.sock.handshake(deadline)?;
        let rustls::StreamOwned { conn, sock } = &mut self.0;
        // One socket call per turn, so that each gets only the time which is left.
        while conn.is_handshaking() || conn.wants_write() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(handshake_timeout());
            }
            sock.set_read_timeout(Some(left))?;
            sock.set_write_timeout(Some(left))?;
            let result = if conn.wants_write() {
                conn.write_tls(sock).and_then(|_| sock.flush())
            } else {
                match conn.read_tls(sock) {
                    Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
                    Ok(_) => conn.process_new_packets().map(drop).map_err(|e| {
                        // Tells the peer why.
                        let _ = conn.write_tls(sock);
                        io::Error::new(io::ErrorKind::InvalidData, e)
                    }),
                    Err(e) => Err(e),
                }
            };
            match result {
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                    return Err(handshake_timeout());
                }
                Err(e) if e.kind() != io::ErrorKind::Interrupted => return Err(e),
                _ => {}
            }
        }
        sock.set_read_timeout(None)?;
        sock.set_write_timeout(None)
    }

    fn has_buffered_data(&self) -> bool {
        // rustls wants no more input while decrypted data waits to be read.
        !self.0.conn.wants_read() || self.0.sock.has_buffered_data()
    }

    fn close_notify(&mut self) {
        let rustls::StreamOwned { conn, sock } = &mut self.0;
        if !conn.is_handshaking() {
            conn.send_close_notify();
            // A peer which doesn't read must not hold the thread.
            if sock.set_write_timeout(Some(CLOSE_NOTIFY_TIMEOUT)).is_ok() {
                let _ = conn.write_tls(sock);
            }
        }
        sock.close_notify();
    }
}
