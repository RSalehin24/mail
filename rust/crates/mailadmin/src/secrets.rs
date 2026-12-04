//! The secrets file (`/etc/mailadmin/secrets.toml`, handed to the service by systemd's
//! `LoadCredential=`, 07 section 6). Errors never quote the file, which would print a secret.

use std::error::Error;
use std::path::{Path, PathBuf};

use mailadmin_core::Secret;
use serde::Deserialize;

/// Where the file is outside the service.
const DEFAULT_PATH: &str = "/etc/mailadmin/secrets.toml";
/// Its name among the service's credentials.
const CREDENTIAL_NAME: &str = "secrets.toml";
/// Far more than a few tokens need.
const MAX_BYTES: u64 = 64 * 1024;
/// Permission bits for others than the owner and group.
const OTHERS: u32 = 0o007;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    cloudflare_dns_token: Option<String>,
    backup_password: Option<String>,
    r2_access_key_id: Option<String>,
    r2_secret_access_key: Option<String>,
}

/// The secrets the server uses. The file may be empty.
#[derive(Debug, Default)]
pub struct Secrets {
    /// The Cloudflare token that edits the zone's DNS (D-191): boot address update, ACME.
    pub cloudflare_dns_token: Option<Secret<String>>,
    /// Derives the backup keys (7.8); losing it loses the backups.
    pub backup_password: Option<Secret<String>>,
    /// The R2 access key id for the backup bucket.
    pub r2_access_key_id: Option<Secret<String>>,
    /// The R2 secret access key.
    pub r2_secret_access_key: Option<Secret<String>>,
}

/// The file systemd handed the service, or the default path when run by hand.
pub fn service_path() -> PathBuf {
    std::env::var_os("CREDENTIALS_DIRECTORY").map_or_else(
        || PathBuf::from(DEFAULT_PATH),
        |directory| Path::new(&directory).join(CREDENTIAL_NAME),
    )
}

/// Reads and checks the file at `path`.
pub fn load(path: &Path) -> Result<Secrets, Box<dyn Error>> {
    let text = read_private(path).map_err(|error| format!("{}: {error}", path.display()))?;
    parse(&text).map_err(|error| format!("{}: {error}", path.display()).into())
}

/// The file's text, if it is a regular file (not a link) that others cannot read, of a
/// sensible size (as the old `protected_bytes`).
fn read_private(path: &Path) -> Result<String, String> {
    use std::io::Read as _;
    use std::os::unix::fs::MetadataExt as _;
    let unreadable = |error: std::io::Error| format!("cannot read: {error}");
    // Looked at without following a link, then opened; the same file must be found both times.
    let named = std::fs::symlink_metadata(path).map_err(unreadable)?;
    let file = std::fs::File::open(path).map_err(unreadable)?;
    let opened = file.metadata().map_err(unreadable)?;
    let same = (named.dev(), named.ino()) == (opened.dev(), opened.ino());
    if !named.file_type().is_file() || !same || opened.mode() & OTHERS != 0 {
        return Err("must be a regular file others cannot read (0600 or 0640)".to_owned());
    }
    if opened.len() > MAX_BYTES {
        return Err("too large".to_owned());
    }
    let mut text = String::new();
    file.take(MAX_BYTES)
        .read_to_string(&mut text)
        .map_err(|_| "not readable as text".to_owned())?;
    Ok(text)
}

fn parse(text: &str) -> Result<Secrets, String> {
    let file: File = toml::from_str(text)
        .map_err(|_| "not valid TOML, or a key this server does not know".to_owned())?;
    Ok(Secrets {
        cloudflare_dns_token: token(file.cloudflare_dns_token, "cloudflare_dns_token")?,
        backup_password: password(file.backup_password)?,
        r2_access_key_id: token(file.r2_access_key_id, "r2_access_key_id")?,
        r2_secret_access_key: token(file.r2_secret_access_key, "r2_secret_access_key")?,
    })
}

/// A token or key: printable ASCII without spaces (it goes into HTTP headers).
fn token(value: Option<String>, name: &str) -> Result<Option<Secret<String>>, String> {
    value
        .map(|token| {
            let usable = !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_graphic());
            usable
                .then(|| Secret::new(token))
                .ok_or_else(|| format!("{name} must be printable ASCII without spaces"))
        })
        .transpose()
}

/// The backup password: at least 16 characters (it protects every backup).
fn password(value: Option<String>) -> Result<Option<Secret<String>>, String> {
    value
        .map(|password| {
            (password.chars().count() >= 16)
                .then(|| Secret::new(password))
                .ok_or_else(|| "backup_password must have at least 16 characters".to_owned())
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_file_has_no_secrets_and_a_token_is_read() {
        assert!(parse("").expect("empty").cloudflare_dns_token.is_none());
        let secrets = parse("cloudflare_dns_token = \"abc-123_x\"\n").expect("token");
        let token = secrets.cloudflare_dns_token.expect("token");
        assert_eq!(token.expose(), "abc-123_x");
    }

    #[test]
    fn only_a_private_regular_file_is_read() {
        use std::os::unix::fs::PermissionsExt as _;
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("secrets.toml");
        std::fs::write(&path, "").expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).expect("mode");
        assert!(load(&path).is_ok());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("mode");
        assert!(load(&path).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("mode");
        let link = directory.path().join("link.toml");
        std::os::unix::fs::symlink(&path, &link).expect("link");
        assert!(load(&link).is_err());
        assert!(load(directory.path()).is_err());
    }

    #[test]
    fn mistakes_are_refused_without_quoting_the_file() {
        for text in [
            "cloudflare_dns_token = \"very-secret\nvalue\"",
            "cloudflare_dns_tokn = \"very-secret\"\n",
            "cloudflare_dns_token = \"very secret\"\n",
            "cloudflare_dns_token = \"\"\n",
            "cloudflare_dns_token = \"very-secret",
        ] {
            let error = parse(text).expect_err("refused");
            assert!(!error.contains("very"), "{error}");
        }
    }
}
