//! The configuration file (`/etc/mailadmin/config.toml`). It holds no secrets.

use std::error::Error;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use mailadmin_core::{Address, is_domain};
use serde::Deserialize;

/// What the file says, as written.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    hostname: String,
    primary_domain: String,
    postmaster: String,
    data_directory: PathBuf,
    smtp: Listener,
    imap: Option<Listener>,
    tls: Option<Tls>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Listener {
    listen: SocketAddr,
}

/// PEM files of the certificate `STARTTLS` presents (ACME replaces this in R5).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tls {
    /// The certificate chain.
    pub certificate: PathBuf,
    /// Its private key.
    pub key: PathBuf,
}

/// A checked configuration.
#[derive(Debug, Clone)]
pub struct Config {
    pub hostname: String,
    pub primary_domain: String,
    pub postmaster: Address,
    pub data_directory: PathBuf,
    pub smtp_listen: SocketAddr,
    /// IMAP is served only when this is set; it needs `tls`.
    pub imap_listen: Option<SocketAddr>,
    pub tls: Option<Tls>,
}

pub fn load(path: &Path) -> Result<Config, Box<dyn Error>> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    parse(&text).map_err(|error| format!("{}: {error}", path.display()).into())
}

fn parse(text: &str) -> Result<Config, Box<dyn Error>> {
    let file: File = toml::from_str(text)?;
    for (name, value) in [
        ("hostname", &file.hostname),
        ("primary_domain", &file.primary_domain),
    ] {
        if !is_domain(value) || *value != value.to_ascii_lowercase() {
            return Err(format!("{name} must be a lower-case domain name").into());
        }
    }
    let postmaster = Address::parse(&file.postmaster)?;
    if postmaster.domain() != file.primary_domain || postmaster.is_reserved() {
        return Err(
            "postmaster must be a mailbox of the primary domain, not a reserved name".into(),
        );
    }
    if file.imap.is_some() && file.tls.is_none() {
        return Err("[imap] needs [tls]: passwords are never taken in clear text".into());
    }
    if !file.data_directory.is_absolute() {
        return Err("data_directory must be an absolute path".into());
    }
    Ok(Config {
        hostname: file.hostname,
        primary_domain: file.primary_domain,
        postmaster,
        data_directory: file.data_directory,
        smtp_listen: file.smtp.listen,
        imap_listen: file.imap.map(|imap| imap.listen),
        tls: file.tls,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"
        hostname = "mail.rsalehin24.me"
        primary_domain = "rsalehin24.me"
        postmaster = "mail@rsalehin24.me"
        data_directory = "/var/lib/mailadmin"
        [smtp]
        listen = "[::]:25"
    "#;

    #[test]
    fn a_complete_file_is_read() {
        let config = parse(GOOD).expect("config");
        assert_eq!(config.smtp_listen.port(), 25);
        assert!(config.tls.is_none());
        let with_tls = format!("{GOOD}[tls]\ncertificate = \"/c\"\nkey = \"/k\"\n");
        assert!(parse(&with_tls).expect("config").tls.is_some());
        let imap = "[imap]\nlisten = \"[::]:993\"\n";
        let both = parse(&format!("{with_tls}{imap}")).expect("config");
        assert_eq!(both.imap_listen.map(|address| address.port()), Some(993));
        // Without a certificate there is nothing to protect the password with.
        assert!(parse(&format!("{GOOD}{imap}")).is_err());
    }

    #[test]
    fn the_example_file_for_deployment_is_valid() {
        let example = include_str!("../../../deploy/config.example.toml");
        let config = parse(example).expect("config");
        assert_eq!(config.smtp_listen.port(), 25);
        // The commented-out sections must be valid too once uncommented.
        let all: String = example
            .lines()
            .map(|line| {
                let commented = line
                    .strip_prefix("# ")
                    .filter(|rest| rest.starts_with('[') || rest.split_once(" = ").is_some());
                format!("{}\n", commented.unwrap_or(line))
            })
            .collect();
        let config = parse(&all).expect("config");
        assert!(config.tls.is_some() && config.imap_listen.is_some());
    }

    #[test]
    fn mistakes_stop_the_start() {
        for (from, to) in [
            ("hostname =", "hostnme ="),
            ("\"mail.rsalehin24.me\"", "\"Mail.rsalehin24.me\""),
            ("\"rsalehin24.me\"", "\"not a domain\""),
            ("\"mail@rsalehin24.me\"", "\"mail@example.org\""),
            ("\"mail@rsalehin24.me\"", "\"postmaster@rsalehin24.me\""),
            ("\"/var/lib/mailadmin\"", "\"data\""),
            ("\"[::]:25\"", "\"25\""),
            ("[smtp]", "[smtp]\nunknown = 1"),
        ] {
            let text = GOOD.replace(from, to);
            assert_ne!(text, GOOD, "{from}");
            assert!(parse(&text).is_err(), "{to}");
        }
    }
}
