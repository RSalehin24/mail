//! `mailadmin bootstrap`: issue the token that opens first-run setup of the dashboard.
//!
//! The store is locked while the server runs, so this works with the server stopped.

use std::error::Error;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use mailadmin_web::issue_setup_token;

use crate::data_directory;

/// Runs `bootstrap DATA_DIR`.
pub fn run(arguments: &[&str]) -> Result<String, Box<dyn Error>> {
    let [directory] = arguments else {
        return Err("usage: bootstrap DATA_DIR".into());
    };
    let mut store = data_directory::open(directory)?;
    let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
    let token = issue_setup_token(&mut store, Path::new(directory), now)?;
    Ok(format!(
        "Setup token, valid for 30 minutes and shown only now:\n{}",
        token.expose()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prints_a_fresh_token_and_leaves_the_keys_in_the_data_directory() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().to_str().expect("utf8");
        let first = run(&[path]).expect("first");
        let second = run(&[path]).expect("second");
        let token = |text: &str| text.lines().last().unwrap_or_default().to_owned();
        assert_eq!(token(&first).len(), 64);
        assert_ne!(token(&first), token(&second));
        assert!(directory.path().join("keys").is_file());
    }

    #[test]
    fn wrong_usage_is_an_error() {
        assert!(run(&[]).is_err());
        assert!(run(&["a", "b"]).is_err());
    }
}
