//! All network I/O: listeners, TLS, connection limits and timeouts. The protocol rules live in
//! pure crates; this one only moves bytes and carries out what they ask for.

mod acme;
mod brevo_domains;
mod certificate;
mod changes;
mod cloudflare;
mod connection;
mod delivery;
mod domain_dns;
mod https_client;
mod imap_accounts;
mod imap_connection;
mod imap_server;
mod judge;
mod local_delivery;
mod outbound;
mod permits;
mod public_address;
mod relay;
mod s3;
mod sending_rate;
mod smtp_server;
mod spool;
mod submission;
mod tls;

pub use acme::{
    AcmeClient, AcmeDirectory, AcmeError, CERTIFICATE_DIRECTORY, CHAIN_FILE, Issued, KEY_FILE,
    save_issued, write_private,
};
pub use brevo_domains::{BrevoDomain, BrevoDomains, BrevoError, BrevoRecord};
pub use certificate::not_after;
pub use changes::Changes;
pub use cloudflare::{
    ARecord, CloudflareDns, CloudflareError, DnsRecord, NewRecord, is_cloudflare_id,
};
pub use connection::Timeouts;
pub use delivery::{Delivery, Incoming};
pub use domain_dns::{Answer, DomainDns, Lookup, SystemDns};
pub use https_client::{HttpsClient, HttpsError, HttpsLimits, HttpsReply};
pub use imap_accounts::{Refusal, SignIn};
pub use imap_connection::ImapTimeouts;
pub use imap_server::{ImapBackend, ImapServer, ImapSettings};
pub use judge::Judge;
pub use local_delivery::{DeliverySettings, LocalDelivery, Receiving, Storage};
pub use outbound::{QueueWorker, RelaySource, Sending};
pub use permits::{ConnectionLimits, Permit, Permits};
pub use public_address::{
    AddressRecords, ExternalAddress, GoogleMetadata, METADATA_LIMITS, Pending, UpdateError,
    Updated, update_at_start, update_record,
};
pub use relay::{
    Envelope, Outcome, RelayConnection, RelayError, RelaySettings, RelayTimeouts, trusted_roots,
};
pub use s3::{Bucket, BucketAddress, Listed, S3Credentials, S3Error};
pub use sending_rate::RateLimits;
pub use smtp_server::{SmtpServer, SmtpSettings};
pub use submission::{Submission, SubmissionSettings, Submitting, largest_message};
pub use tls::{TlsError, TlsSource, self_signed};
