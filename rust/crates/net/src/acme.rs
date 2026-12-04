//! ACME (RFC 8555) DNS-01 for the mail host's certificate (7.1, 03 section 7), with
//! `instant-acme` (D-190) speaking through our own HTTPS client and roots. The challenge is a
//! TXT record at `_acme-challenge.<host>` made through Cloudflare and always removed again.
//! The account key is kept in a file (mode 0600) so renewals reuse the account.

use std::error::Error as StdError;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;

use http_body_util::{BodyExt as _, Full};
use hyper::body::Bytes;
use instant_acme::{
    Account, AccountCredentials, AuthorizationStatus, BodyWrapper, BytesResponse, ChallengeType,
    HttpClient, Identifier, LetsEncrypt, NewAccount, NewOrder, OrderStatus, RetryPolicy,
};
use mailadmin_core::Secret;

use crate::{CloudflareDns, CloudflareError, HttpsClient, NewRecord};

/// How long a published challenge is given to reach Cloudflare's name servers.
const PROPAGATION: Duration = Duration::from_secs(20);

/// Which Let's Encrypt service to use: staging for tests (03 section 7), production for real.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcmeDirectory {
    /// Untrusted test certificates, generous limits.
    Staging,
    /// Real certificates.
    Production,
}

impl AcmeDirectory {
    fn url(self) -> &'static str {
        match self {
            Self::Staging => LetsEncrypt::Staging.url(),
            Self::Production => LetsEncrypt::Production.url(),
        }
    }

    /// The account file's name; the two services have separate accounts.
    fn account_file(self) -> &'static str {
        match self {
            Self::Staging => "acme-account-staging.json",
            Self::Production => "acme-account.json",
        }
    }
}

/// A new certificate: its chain and private key as PEM.
pub struct Issued {
    /// Leaf first, then the intermediates.
    pub chain_pem: String,
    /// The certificate's private key.
    pub key_pem: Secret<String>,
}

/// Why no certificate was issued.
#[derive(Debug, thiserror::Error)]
pub enum AcmeError {
    /// The ACME service refused or failed.
    #[error("ACME: {0}")]
    Acme(String),
    /// The challenge record could not be made or removed.
    #[error("challenge record: {0}")]
    Dns(#[from] CloudflareError),
    /// The account file could not be read or written.
    #[error("ACME account file: {0}")]
    Account(String),
}

impl From<instant_acme::Error> for AcmeError {
    fn from(error: instant_acme::Error) -> Self {
        Self::Acme(error.to_string())
    }
}

/// Our HTTPS client as `instant-acme`'s transport.
struct Transport(HttpsClient);

impl HttpClient for Transport {
    fn request(
        &self,
        request: hyper::Request<BodyWrapper<Bytes>>,
    ) -> Pin<Box<dyn Future<Output = Result<BytesResponse, instant_acme::Error>> + Send>> {
        let https = self.0.clone();
        Box::pin(async move {
            let other = |error: Box<dyn StdError + Send + Sync>| instant_acme::Error::Other(error);
            let (parts, body) = request.into_parts();
            // The request body cannot fail (its error type has no values).
            let Ok(collected) = body.collect().await;
            let bytes = collected.to_bytes();
            let reply = https
                .send(hyper::Request::from_parts(parts, Full::new(bytes)))
                .await
                .map_err(|error| other(Box::new(error)))?;
            let mut response = hyper::Response::new(Full::new(Bytes::from(reply.body)));
            *response.status_mut() = hyper::StatusCode::from_u16(reply.status)
                .map_err(|error| other(Box::new(error)))?;
            *response.headers_mut() = reply.headers;
            Ok(BytesResponse::from(response))
        })
    }
}

/// Issues certificates from one ACME directory, keeping its account in `directory`.
pub struct AcmeClient {
    https: HttpsClient,
    service: AcmeDirectory,
    account_file: PathBuf,
}

impl AcmeClient {
    /// A client for `service`, keeping its account file in `directory`.
    #[must_use]
    pub fn new(https: HttpsClient, service: AcmeDirectory, directory: &Path) -> Self {
        Self {
            https,
            service,
            account_file: directory.join(service.account_file()),
        }
    }

    /// A certificate for `hosts` (one certificate, every name), each proven through a TXT
    /// record in `dns`'s zone.
    pub async fn issue(&self, hosts: &[String], dns: &CloudflareDns) -> Result<Issued, AcmeError> {
        let account = self.account().await?;
        let identifiers: Vec<Identifier> = hosts.iter().cloned().map(Identifier::Dns).collect();
        let mut order = account.new_order(&NewOrder::new(&identifiers)).await?;
        let mut published = Vec::new();
        let outcome = answer(&mut order, dns, &mut published).await;
        // The challenge records go whatever happened; a leftover would only confuse.
        for id in published {
            if let Err(error) = dns.delete(&id).await {
                tracing::warn!(component = "acme", %error, "removing a challenge record failed");
            }
        }
        outcome?;
        let status = order.poll_ready(&RetryPolicy::default()).await?;
        if status != OrderStatus::Ready {
            return Err(AcmeError::Acme(format!("order ended {status:?}")));
        }
        let key_pem = order.finalize().await?;
        let chain_pem = order.poll_certificate(&RetryPolicy::default()).await?;
        Ok(Issued {
            chain_pem,
            key_pem: Secret::new(key_pem),
        })
    }

    /// The saved account, or a new one saved for next time.
    async fn account(&self) -> Result<Account, AcmeError> {
        let builder = || Account::builder_with_http(Box::new(Transport(self.https.clone())));
        if let Ok(text) = std::fs::read(&self.account_file) {
            let credentials: AccountCredentials = serde_json::from_slice(&text)
                .map_err(|error| AcmeError::Account(error.to_string()))?;
            return Ok(builder().from_credentials(credentials).await?);
        }
        let new = NewAccount {
            contact: &[],
            terms_of_service_agreed: true,
            only_return_existing: false,
        };
        let (account, credentials) = builder()
            .create(&new, self.service.url().to_owned(), None)
            .await?;
        let text = serde_json::to_vec(&credentials)
            .map_err(|error| AcmeError::Account(error.to_string()))?;
        write_private(&self.account_file, &text)
            .map_err(|error| AcmeError::Account(error.to_string()))?;
        Ok(account)
    }
}

/// Publishes the DNS-01 answer of every pending authorization and tells the service it is
/// ready; the identifiers of the records made are pushed to `published`.
async fn answer(
    order: &mut instant_acme::Order,
    dns: &CloudflareDns,
    published: &mut Vec<String>,
) -> Result<(), AcmeError> {
    let mut authorizations = order.authorizations();
    while let Some(result) = authorizations.next().await {
        let mut authorization = result?;
        match authorization.status {
            AuthorizationStatus::Pending => {}
            AuthorizationStatus::Valid => continue,
            other => return Err(AcmeError::Acme(format!("authorization {other:?}"))),
        }
        let mut challenge = authorization
            .challenge(ChallengeType::Dns01)
            .ok_or_else(|| AcmeError::Acme("no DNS-01 challenge offered".to_owned()))?;
        let record = NewRecord {
            kind: "TXT".to_owned(),
            name: format!("_acme-challenge.{}", challenge.identifier()),
            content: challenge.key_authorization().dns_value(),
            priority: None,
        };
        published.push(dns.create(&record).await?);
        tokio::time::sleep(PROPAGATION).await;
        challenge.set_ready().await?;
    }
    Ok(())
}

/// Where a server keeps the certificates it issued: `<data_directory>/tls`.
pub const CERTIFICATE_DIRECTORY: &str = "tls";
/// The chain's file there.
pub const CHAIN_FILE: &str = "chain.pem";
/// The key's file there.
pub const KEY_FILE: &str = "key.pem";

/// Keeps `issued` in `directory` (owner-only), the key first: a chain without its key is never
/// left behind.
pub fn save_issued(directory: &Path, issued: &Issued) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
    write_private(
        &directory.join(KEY_FILE),
        issued.key_pem.expose().as_bytes(),
    )?;
    write_private(&directory.join(CHAIN_FILE), issued.chain_pem.as_bytes())
}

/// Writes `bytes` to `path` readable by its owner only, replacing it in one step.
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let temporary = path.with_extension("new");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    std::fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_service_has_its_own_account_file() {
        assert_ne!(
            AcmeDirectory::Staging.account_file(),
            AcmeDirectory::Production.account_file()
        );
        assert!(AcmeDirectory::Staging.url().contains("staging"));
        assert!(!AcmeDirectory::Production.url().contains("staging"));
    }

    #[test]
    fn private_files_are_owner_only_and_replaced_whole() {
        use std::os::unix::fs::PermissionsExt as _;
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("key.pem");
        write_private(&path, b"first").expect("write");
        write_private(&path, b"second").expect("rewrite");
        assert_eq!(std::fs::read(&path).expect("read"), b"second");
        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        assert!(!path.with_extension("new").exists());
    }
}
