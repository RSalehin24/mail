//! Shared types for the mail application.

mod address;
mod base64;
mod hex;
mod routing;
mod secret;

pub use address::{Address, AddressError, is_domain};
pub use base64::{decode_base64, encode_base64};
pub use hex::{from_hex, hex};
pub use routing::{Route, route};
pub use secret::Secret;
