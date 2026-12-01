//! Shared types for the mail application.

mod address;
mod secret;

pub use address::{Address, AddressError, is_domain};
pub use secret::Secret;
