//! Throwaway certificates and a client that trusts exactly them.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls::{ClientConfig, RootCertStore, SupportedProtocolVersion};
use tokio_rustls::TlsConnector;

pub struct Certificate {
    pub chain: Vec<u8>,
    pub key: Vec<u8>,
}

/// A throwaway self-signed certificate; no private key is kept in the repository.
pub fn certificate(directory: &Path, name: &str) -> Certificate {
    let (chain, key) = (directory.join("chain.pem"), directory.join("key.pem"));
    let status = Command::new("/usr/bin/openssl")
        .args(["req", "-x509", "-newkey", "ec", "-nodes", "-days", "1"])
        .args(["-pkeyopt", "ec_paramgen_curve:prime256v1"])
        .args(["-subj", &format!("/CN={name}")])
        .args(["-addext", &format!("subjectAltName=DNS:{name}")])
        .args(["-addext", "basicConstraints=critical,CA:FALSE"])
        .arg("-keyout")
        .arg(&key)
        .arg("-out")
        .arg(&chain)
        .stderr(std::process::Stdio::null())
        .status()
        .expect("run openssl");
    assert!(status.success());
    Certificate {
        chain: std::fs::read(chain).expect("chain"),
        key: std::fs::read(key).expect("key"),
    }
}

pub fn connector(chain: &[u8], version: &'static SupportedProtocolVersion) -> TlsConnector {
    let mut roots = RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(chain) {
        roots.add(certificate.expect("certificate")).expect("add");
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[version])
        .expect("version")
        .with_root_certificates(roots)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}
