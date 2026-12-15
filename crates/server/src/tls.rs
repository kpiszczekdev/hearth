//! Self-signed TLS identity. Clients pin the certificate fingerprint on first
//! connect (trust on first use), the same model SSH and Mumble use.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};

pub fn load_or_create(dir: &Path) -> Result<(Arc<ServerConfig>, String)> {
    let cert_path = dir.join("cert.der");
    let key_path = dir.join("key.der");
    if !cert_path.exists() || !key_path.exists() {
        let ck = rcgen::generate_simple_self_signed(vec!["hearth".to_string()])
            .context("generating TLS certificate")?;
        std::fs::write(&cert_path, ck.cert.der())?;
        std::fs::write(&key_path, ck.key_pair.serialize_der())?;
    }
    let cert = CertificateDer::from(std::fs::read(&cert_path)?);
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(std::fs::read(&key_path)?));
    let fingerprint = hex::encode(Sha256::digest(cert.as_ref()));

    // ring instead of aws-lc-rs: builds on Windows without NASM. Voice is sealed separately.
    #[allow(deprecated)]
    let config =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .context("loading TLS certificate")?;
    Ok((Arc::new(config), fingerprint))
}
