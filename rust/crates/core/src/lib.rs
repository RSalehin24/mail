//! Shared types for the mail application.

mod address;
mod hex;
mod routing;
mod secret;

pub use address::{Address, AddressError, is_domain};
pub use hex::hex;
pub use routing::{Route, route};
pub use secret::Secret;
