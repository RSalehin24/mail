//! The server certificate, replaceable while connections are being accepted.

use std::sync::{Arc, PoisonError, RwLock};

use rustls::ServerConfig;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::TlsAcceptor;

use crate::certificate::not_after;

/// Why a certificate or key cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    /// The PEM text holds no certificate or key, or cannot be read.
    #[error("invalid certificate or key PEM")]
    Pem,
    /// The TLS library refused them (for example a key that does not match).
    #[error("certificate or key refused: {0}")]
    Refused(#[from] rustls::Error),
}

/// TLS 1.2 and 1.3 with the current certificate.
#[derive(Debug)]
pub struct TlsSource {
    current: RwLock<Current>,
}

/// The configuration served and when its certificate expires.
#[derive(Debug)]
struct Current {
    config: Arc<ServerConfig>,
    expiry: Option<i64>,
}

impl TlsSource {
    /// Loads a PEM certificate chain and its private key.
    pub fn from_pem(chain: &[u8], key: &[u8]) -> Result<Self, TlsError> {
        Ok(Self {
            current: RwLock::new(config(chain, key)?),
        })
    }

    /// Uses a new certificate for connections from now on; a refused one changes nothing.
    pub fn replace(&self, chain: &[u8], key: &[u8]) -> Result<(), TlsError> {
        let current = config(chain, key)?;
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = current;
        Ok(())
    }

    /// When the certificate served now expires (Unix time), if it could be read.
    #[must_use]
    pub fn expiry(&self) -> Option<i64> {
        self.current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .expiry
    }

    /// An acceptor with the certificate of this moment.
    #[must_use]
    pub fn acceptor(&self) -> TlsAcceptor {
        let current = self.current.read().unwrap_or_else(PoisonError::into_inner);
        TlsAcceptor::from(Arc::clone(&current.config))
    }
}

fn config(chain: &[u8], key: &[u8]) -> Result<Current, TlsError> {
    let chain = CertificateDer::pem_slice_iter(chain)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| TlsError::Pem)?;
    if chain.is_empty() {
        return Err(TlsError::Pem);
    }
    let expiry = chain.first().and_then(|leaf| not_after(leaf));
    let key = PrivateKeyDer::from_pem_slice(key).map_err(|_| TlsError::Pem)?;
    let provider = Arc::new(aws_lc_rs::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(chain, key)?;
    Ok(Current {
        config: Arc::new(config),
        expiry,
    })
}
