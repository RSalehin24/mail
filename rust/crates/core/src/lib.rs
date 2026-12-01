//! Shared types for the mail application.

mod address;
mod hex;
mod secret;

pub use address::{Address, AddressError, is_domain};
pub use hex::hex;
pub use secret::Secret;
