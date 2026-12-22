//! TLS for the control and file connections (the voice key travels over it).
//!
//! * `--tls-cert/--tls-key` given: use that certificate (e.g. Let's Encrypt). Clients then
//!   verify it against public CAs.
//! * Otherwise a self-signed certificate is generated once and kept in `--tls-dir`.
//!   Clients pin it on first use (TOFU); its fingerprint is printed at startup.

use std::{fs, path::Path, sync::Arc};

use anyhow::Context;
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use sha2::{Digest, Sha256};
use tokio_rustls::TlsAcceptor;
use tracing::info;

pub fn acceptor(
    cert: Option<&Path>,
    key: Option<&Path>,
    dir: &Path,
    extra_names: &[String],
) -> anyhow::Result<TlsAcceptor> {
    let (cert_path, key_path) = match (cert, key) {
        (Some(c), Some(k)) => (c.to_path_buf(), k.to_path_buf()),
        (None, None) => {
            let (c, k) = (dir.join("cert.pem"), dir.join("key.pem"));
            if !c.exists() || !k.exists() {
                fs::create_dir_all(dir)?;
                let mut names = vec!["localhost".to_string()];
                names.extend(extra_names.iter().cloned());
                let ck = rcgen::generate_simple_self_signed(names)?;
                fs::write(&c, ck.cert.pem())?;
                write_private(&k, ck.signing_key.serialize_pem().as_bytes())?;
                info!("generated self-signed certificate in {}", dir.display());
            }
            (c, k)
        }
        _ => anyhow::bail!("--tls-cert and --tls-key must be given together"),
    };

    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(&cert_path)
        .with_context(|| format!("reading {}", cert_path.display()))?
        .collect::<Result<_, _>>()?;
    let leaf = certs.first().context("certificate file is empty")?;
    info!("TLS certificate sha256 fingerprint: {}", hex(&Sha256::digest(leaf)));
    let key = PrivateKeyDer::from_pem_file(&key_path)
        .with_context(|| format!("reading {}", key_path.display()))?;

    // Ring keeps the build free of aws-lc; moving to it is what post-quantum TLS needs.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    Ok(TlsAcceptor::from(Arc::new(cfg)))
}

pub(crate) fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
        f.write_all(data)
    }
    #[cfg(not(unix))]
    fs::write(path, data)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
