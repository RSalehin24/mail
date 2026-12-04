//! The dashboard: HTTP server and API, sign-in (sealing keys, TOTP, first-run setup).

pub mod backup_secrets;
pub mod backups;
pub mod dns_setup;
pub mod domains;
mod enrollment;
pub mod forwarding;
pub mod http;
mod keys;
pub mod mail_index;
pub mod mailboxes;
pub mod monitor;
pub mod notices;
mod offer;
pub mod recovery;
pub mod relay;
pub mod relay_desk;
pub mod sign_in;
pub mod site_setup;
mod totp;
pub mod webmail;

pub use enrollment::{
    Confirmation, Enrollment, SetupError, hash_master_password, issue_setup_token,
};
pub use keys::{KeyError, SecretKeys};
pub use offer::TotpOffer;
pub use totp::TotpSecret;
