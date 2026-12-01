//! Password hashing and sign-in factors.

mod password;

pub use password::{PasswordError, PasswordHasher, check_master_password};
