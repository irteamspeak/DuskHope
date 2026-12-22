//! Client-side TLS trust: public CA first, otherwise trust-on-first-use pinning.
//!
//! A server with a real certificate (Let's Encrypt, …) is verified normally. A self-signed
//! server is pinned by SHA-256 fingerprint on first connect; if the certificate ever changes
//! the connection is refused until the user removes the pin.

use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::Arc,
};

use parking_lot::Mutex;
use rustls::{
    client::{
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        WebPkiServerVerifier,
    },
    pki_types::{CertificateDer, ServerName, UnixTime},
    DigitallySignedStruct, Error, RootCertStore, SignatureScheme,
};
use sha2::{Digest, Sha256};
use tokio_rustls::TlsConnector;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TlsTrust {
    Unknown,
    /// Certificate chains to a public CA.
    CaVerified,
    /// Matches the fingerprint pinned earlier.
    Pinned(String),
    /// Self-signed and seen for the first time; pinned now.
    NewlyPinned(String),
}

pub fn known_hosts_path() -> PathBuf {
    if let Some(p) = std::env::var_os("DUSKHOPE_KNOWN_HOSTS") {
        return PathBuf::from(p);
    }
    crate::config_dir().join("known_hosts")
}

#[derive(Debug)]
struct Verifier {
    ca: Arc<WebPkiServerVerifier>,
    host: String,
    path: PathBuf,
    pins: Mutex<HashMap<String, String>>,
    result: Arc<Mutex<TlsTrust>>,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Verifier {
    fn save(&self, pins: &HashMap<String, String>) {
        let text: String = pins.iter().map(|(h, f)| format!("{h} {f}\n")).collect();
        if let Some(dir) = self.path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let _ = fs::write(&self.path, text);
    }
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if self.ca.verify_server_cert(end_entity, intermediates, server_name, ocsp, now).is_ok() {
            *self.result.lock() = TlsTrust::CaVerified;
            return Ok(ServerCertVerified::assertion());
        }
        let fp = hex(&Sha256::digest(end_entity.as_ref()));
        let mut pins = self.pins.lock();
        match pins.get(&self.host) {
            Some(p) if *p == fp => *self.result.lock() = TlsTrust::Pinned(fp),
            Some(_) => {
                return Err(Error::General(format!(
                    "certificate for {} changed (possible man-in-the-middle). New fingerprint {fp}; \
                     remove its line from {} if the change is expected",
                    self.host,
                    self.path.display()
                )))
            }
            None => {
                pins.insert(self.host.clone(), fp.clone());
                self.save(&pins);
                *self.result.lock() = TlsTrust::NewlyPinned(fp);
            }
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.ca.verify_tls12_signature(m, c, d)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.ca.verify_tls13_signature(m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.ca.supported_verify_schemes()
    }
}

/// Build a connector for `host` (the name used for SNI and as the pin key, e.g. `1.2.3.4:7878`).
pub fn connector(host_key: &str, path: PathBuf) -> anyhow::Result<(TlsConnector, Arc<Mutex<TlsTrust>>)> {
    // Ring keeps the build free of aws-lc; moving to it is what post-quantum TLS needs.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let ca = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone()).build()?;

    let pins = fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(h, f)| (h.to_string(), f.trim().to_string()))
        .collect();
    let result = Arc::new(Mutex::new(TlsTrust::Unknown));
    let verifier = Arc::new(Verifier { ca, host: host_key.to_string(), path, pins: Mutex::new(pins), result: result.clone() });

    let cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Ok((TlsConnector::from(Arc::new(cfg)), result))
}
