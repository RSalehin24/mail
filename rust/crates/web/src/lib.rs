//! The dashboard: HTTP server and API, sign-in (sealing keys, TOTP, first-run setup).

mod enrollment;
pub mod http;
mod keys;
mod totp;

pub use enrollment::{Confirmation, Enrollment, SetupError, issue_setup_token};
pub use keys::{KeyError, SecretKeys};
pub use totp::TotpSecret;
