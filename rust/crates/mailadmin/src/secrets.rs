//! The secrets file: a systemd credential (`LoadCredential=secrets.toml`, 02-ARCHITECTURE
//! section 6), read once at start. Values are wrapped at once and never printed.

use std::error::Error;
use std::path::{Path, PathBuf};

use mailadmin_core::Secret;
use serde::Deserialize;

/// Where systemd puts credentials for the service.
const CREDENTIALS: &str = "CREDENTIALS_DIRECTORY";
const FILE: &str = "secrets.toml";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    relay: Option<RelayFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayFile {
    username: String,
    key: String,
}

/// The relay account.
#[derive(Debug, Clone)]
pub struct RelayLogin {
    /// The account name.
    pub username: String,
    /// Its SMTP key.
    pub key: Secret<String>,
}

/// What the secrets file holds that the server uses.
#[derive(Debug, Default)]
pub struct Secrets {
    /// Needed only when `[relay]` is configured.
    pub relay: Option<RelayLogin>,
}

/// The path systemd gave, or `None` when the service has no credentials.
pub fn path() -> Option<PathBuf> {
    std::env::var_os(CREDENTIALS).map(|directory| Path::new(&directory).join(FILE))
}

pub fn load(path: &Path) -> Result<Secrets, Box<dyn Error>> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    // The parser's message could quote a value; say only where it went wrong.
    let file: File = toml::from_str(&text)
        .map_err(|error| format!("{} is not valid: {}", path.display(), position(&error)))?;
    Ok(Secrets {
        relay: file.relay.map(|relay| RelayLogin {
            username: relay.username,
            key: Secret::new(relay.key),
        }),
    })
}

fn position(error: &toml::de::Error) -> String {
    error.span().map_or_else(
        || "cannot be read".to_owned(),
        |span| format!("near byte {}", span.start),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_relay_login_is_read_and_never_shown() {
        let directory = tempfile::tempdir().expect("directory");
        let file = directory.path().join(FILE);
        std::fs::write(
            &file,
            "[relay]\nusername = \"u@example.com\"\nkey = \"xsmtp-secret\"\n",
        )
        .expect("write");
        let secrets = load(&file).expect("secrets");
        let relay = secrets.relay.expect("relay");
        assert_eq!(relay.username, "u@example.com");
        assert_eq!(relay.key.expose(), "xsmtp-secret");
        assert!(!format!("{relay:?}").contains("xsmtp-secret"));
    }

    #[test]
    fn a_broken_file_is_reported_without_its_values() {
        let directory = tempfile::tempdir().expect("directory");
        let file = directory.path().join(FILE);
        std::fs::write(
            &file,
            "[relay]\nusername = \"u\"\nkey = \"xsmtp-secret\nmore\"\n",
        )
        .expect("write");
        let error = load(&file).expect_err("invalid").to_string();
        assert!(!error.contains("xsmtp-secret"), "{error}");
        std::fs::write(&file, "[relay]\nkey = \"xsmtp-secret\"\n").expect("write");
        let error = load(&file).expect_err("incomplete").to_string();
        assert!(!error.contains("xsmtp-secret"), "{error}");
    }
}
