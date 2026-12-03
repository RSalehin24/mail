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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    cloudflare_dns_token: Option<String>,
}

/// The secrets the server uses. The file may be empty.
#[derive(Debug, Default)]
pub struct Secrets {
    /// The Cloudflare token that edits the zone's DNS (D-191): boot address update, ACME.
    pub cloudflare_dns_token: Option<Secret<String>>,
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
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    parse(&text).map_err(|error| format!("{}: {error}", path.display()).into())
}

fn parse(text: &str) -> Result<Secrets, &'static str> {
    let file: File =
        toml::from_str(text).map_err(|_| "not valid TOML, or a key this server does not know")?;
    let token = file
        .cloudflare_dns_token
        .map(|token| {
            let usable = !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_graphic());
            usable
                .then(|| Secret::new(token))
                .ok_or("cloudflare_dns_token must be printable ASCII without spaces")
        })
        .transpose()?;
    Ok(Secrets {
        cloudflare_dns_token: token,
    })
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
