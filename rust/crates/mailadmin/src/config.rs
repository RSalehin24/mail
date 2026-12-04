//! The configuration file (`/etc/mailadmin/config.toml`). It holds no secrets.

use std::error::Error;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use mailadmin_core::{Address, is_domain};
use mailadmin_net::{AcmeDirectory, is_cloudflare_id};
use serde::Deserialize;

/// What the file says, as written.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    hostname: Option<String>,
    primary_domain: Option<String>,
    postmaster: Option<String>,
    data_directory: PathBuf,
    smtp: Listener,
    imap: Option<Listener>,
    submission: Option<Listener>,
    web: Option<Web>,
    tls: Option<Tls>,
    dns_update: Option<DnsUpdateFile>,
    backup: Option<BackupFile>,
    acme: Option<AcmeFile>,
}

/// Certificates by ACME as written: `staging` or `production`, and the Cloudflare zone the
/// DNS-01 challenge is published in.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AcmeFile {
    directory: String,
    zone_id: String,
}

/// The server keeps its own certificate for `hostname` (7.1); `[tls]` stays the first one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Acme {
    /// Let's Encrypt staging or production.
    pub directory: AcmeDirectory,
    /// Cloudflare's zone identifier.
    pub zone_id: String,
}

/// Where backups go (7.8): an S3 endpoint (R2) and bucket.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupFile {
    endpoint: String,
    bucket: String,
    region: Option<String>,
    prefix: Option<String>,
}

/// The backup bucket (7.8); its keys and the backup password are in the secrets file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backup {
    /// The endpoint host, for example `<account>.r2.cloudflarestorage.com`.
    pub endpoint: String,
    /// The bucket.
    pub bucket: String,
    /// The signing region (`auto` for R2).
    pub region: String,
    /// The folder in the bucket the backups live in (empty, or ending in `/`), so the bucket
    /// can also hold other data, such as the old Restic repository.
    pub prefix: String,
}

/// The boot address update as written: the Cloudflare zone and, if not the hostname, the
/// record's name.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DnsUpdateFile {
    zone_id: String,
    record_name: Option<String>,
}

/// Which A record the server keeps pointed at its address (7.11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsUpdate {
    /// Cloudflare's zone identifier.
    pub zone_id: String,
    /// The record, normally the hostname.
    pub record_name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Listener {
    listen: SocketAddr,
}

/// The dashboard listener and the owner who signs in to it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Web {
    listen: SocketAddr,
    owner: Option<String>,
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

/// Who the server is, as a file written before R9 says (D-241). A new install leaves these
/// out: the setup wizard keeps them in the database.
#[derive(Debug, Clone)]
pub struct FileSite {
    pub hostname: String,
    pub primary_domain: String,
    pub postmaster: Address,
}

/// A checked configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// `hostname`, `primary_domain` and `postmaster`, if the file names them.
    pub site: Option<FileSite>,
    pub data_directory: PathBuf,
    pub smtp_listen: SocketAddr,
    /// IMAP is served only when this is set; it needs `tls`.
    pub imap_listen: Option<SocketAddr>,
    /// Submission is served only when this is set; it needs `tls`.
    pub submission_listen: Option<SocketAddr>,
    /// The dashboard (HTTPS at `https://{hostname}`) is served only when this is set; it
    /// needs `tls`.
    pub web_listen: Option<SocketAddr>,
    /// The address the owner signs in to the dashboard with.
    pub web_owner: Option<Address>,
    pub tls: Option<Tls>,
    /// The boot address update; it needs `cloudflare_dns_token` in the secrets file.
    pub dns_update: Option<DnsUpdate>,
    /// Daily backups; they need `backup_password` and the R2 key in the secrets file.
    pub backup: Option<Backup>,
    /// Certificates by ACME; they need `[tls]` (the certificate to start with) and
    /// `cloudflare_dns_token` in the secrets file.
    pub acme: Option<Acme>,
}

pub fn load(path: &Path) -> Result<Config, Box<dyn Error>> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    parse(&text).map_err(|error| format!("{}: {error}", path.display()).into())
}

/// The three site keys, all or none.
fn file_site(file: &File) -> Result<Option<FileSite>, Box<dyn Error>> {
    let (hostname, primary_domain, postmaster) =
        match (&file.hostname, &file.primary_domain, &file.postmaster) {
            (Some(hostname), Some(primary), Some(postmaster)) => (hostname, primary, postmaster),
            (None, None, None) => return Ok(None),
            _ => return Err("hostname, primary_domain and postmaster go together".into()),
        };
    for (name, value) in [("hostname", hostname), ("primary_domain", primary_domain)] {
        if !is_domain(value) || *value != value.to_ascii_lowercase() {
            return Err(format!("{name} must be a lower-case domain name").into());
        }
    }
    let postmaster = Address::parse(postmaster)?;
    if postmaster.domain() != primary_domain || postmaster.is_reserved() {
        return Err(
            "postmaster must be a mailbox of the primary domain, not a reserved name".into(),
        );
    }
    Ok(Some(FileSite {
        hostname: hostname.clone(),
        primary_domain: primary_domain.clone(),
        postmaster,
    }))
}

fn parse(text: &str) -> Result<Config, Box<dyn Error>> {
    let file: File = toml::from_str(text)?;
    let site = file_site(&file)?;
    // A file that names the site keeps its certificate in [tls]; a new install keeps it in the
    // data directory (or uses a self-signed one while it is being set up).
    let needs_tls = file.imap.is_some() || file.submission.is_some() || file.web.is_some();
    if site.is_some() && needs_tls && file.tls.is_none() {
        return Err(
            "[imap], [submission] and [web] need [tls]: passwords are never taken in clear text"
                .into(),
        );
    }
    let web_owner = file
        .web
        .as_ref()
        .and_then(|web| web.owner.as_deref())
        .map(Address::parse)
        .transpose()
        .map_err(|_| "[web] owner must be an email address")?;
    if !file.data_directory.is_absolute() {
        return Err("data_directory must be an absolute path".into());
    }
    let named = |part: &str| -> Result<&FileSite, Box<dyn Error>> {
        site.as_ref()
            .ok_or_else(|| format!("{part} needs hostname, primary_domain and postmaster").into())
    };
    let dns_update = file
        .dns_update
        .map(|update| dns_update(update, &named("[dns_update]")?.hostname))
        .transpose()?;
    let backup = file.backup.map(backup).transpose()?;
    if file.acme.is_some() {
        named("[acme]")?;
    }
    if file.acme.is_some() && file.tls.is_none() {
        return Err("[acme] needs [tls]: the certificate the server starts with".into());
    }
    let acme = file.acme.map(acme).transpose()?;
    Ok(Config {
        site,
        data_directory: file.data_directory,
        smtp_listen: file.smtp.listen,
        imap_listen: file.imap.map(|imap| imap.listen),
        submission_listen: file.submission.map(|submission| submission.listen),
        web_listen: file.web.map(|web| web.listen),
        web_owner,
        tls: file.tls,
        dns_update,
        backup,
        acme,
    })
}

fn acme(file: AcmeFile) -> Result<Acme, Box<dyn Error>> {
    let directory = match file.directory.as_str() {
        "staging" => AcmeDirectory::Staging,
        "production" => AcmeDirectory::Production,
        _ => return Err("[acme] directory must be \"staging\" or \"production\"".into()),
    };
    if !is_cloudflare_id(&file.zone_id) {
        return Err("[acme] zone_id must be Cloudflare's 32 hex digits".into());
    }
    Ok(Acme {
        directory,
        zone_id: file.zone_id,
    })
}

const REGION_MAX_LENGTH: usize = 32;
const PREFIX_MAX_LENGTH: usize = 64;

fn backup(file: BackupFile) -> Result<Backup, Box<dyn Error>> {
    if !is_domain(&file.endpoint) || file.endpoint != file.endpoint.to_ascii_lowercase() {
        return Err("[backup] endpoint must be a lower-case host name".into());
    }
    let bucket_ok = (3..=63).contains(&file.bucket.len())
        && file
            .bucket
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if !bucket_ok {
        return Err("[backup] bucket must be 3 to 63 lower-case letters, digits or '-'".into());
    }
    let region = file.region.unwrap_or_else(|| "auto".to_owned());
    // The region goes into the SigV4 credential scope of every request.
    let region_ok = (1..=REGION_MAX_LENGTH).contains(&region.len())
        && region
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if !region_ok {
        return Err("[backup] region must be 1 to 32 lower-case letters, digits or '-'".into());
    }
    let prefix = file.prefix.unwrap_or_default();
    // Folders of lower-case letters, digits and '-', each ending in '/': never `..` or `/x`.
    let prefix_ok = prefix.is_empty()
        || (prefix.len() <= PREFIX_MAX_LENGTH
            && prefix.ends_with('/')
            && prefix
                .strip_suffix('/')
                .unwrap_or_default()
                .split('/')
                .all(|part| {
                    !part.is_empty()
                        && part.bytes().all(|byte| {
                            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                        })
                }));
    if !prefix_ok {
        return Err(
            "[backup] prefix must be folders of lower-case letters, digits or '-', ending in '/'"
                .into(),
        );
    }
    Ok(Backup {
        endpoint: file.endpoint,
        bucket: file.bucket,
        region,
        prefix,
    })
}

fn dns_update(file: DnsUpdateFile, hostname: &str) -> Result<DnsUpdate, Box<dyn Error>> {
    if !is_cloudflare_id(&file.zone_id) {
        return Err("[dns_update] zone_id must be Cloudflare's 32 hex digits".into());
    }
    let record_name = file.record_name.unwrap_or_else(|| hostname.to_owned());
    if !is_domain(&record_name) || record_name != record_name.to_ascii_lowercase() {
        return Err("[dns_update] record_name must be a lower-case domain name".into());
    }
    Ok(DnsUpdate {
        zone_id: file.zone_id,
        record_name,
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
        let submission = "[submission]\nlisten = \"[::]:587\"\n";
        assert!(parse(&format!("{GOOD}{submission}")).is_err());
        let web = "[web]\nlisten = \"[::]:443\"\nowner = \"owner@example.org\"\n";
        assert!(parse(&format!("{GOOD}{web}")).is_err());
        // The relay is saved in the dashboard now (D-195), not in this file.
        let relay = "[relay]\nhost = \"smtp-relay.brevo.com\"\nport = 587\n";
        assert!(parse(&format!("{GOOD}{relay}")).is_err());
    }

    #[test]
    fn a_new_install_names_no_site_and_needs_no_certificate_or_owner() {
        let bare = "data_directory = \"/var/lib/mailadmin\"\n[smtp]\nlisten = \"[::]:25\"\n\
                    [web]\nlisten = \"[::]:443\"\n";
        let config = parse(bare).expect("config");
        assert!(config.site.is_none() && config.tls.is_none() && config.web_owner.is_none());
        let partial = format!("hostname = \"mail.rsalehin24.me\"\n{bare}");
        assert!(parse(&partial).is_err(), "the site keys go together");
        let zone = "zone_id = \"0123456789abcdef0123456789abcdef\"\n";
        assert!(
            parse(&format!("{bare}[dns_update]\n{zone}")).is_err(),
            "needs the site keys"
        );
        // A file that names the site still keeps its certificate in [tls].
        let web = "[web]\nlisten = \"[::]:443\"\n";
        assert!(parse(&format!("{GOOD}{web}")).is_err());
    }

    #[test]
    fn a_backup_prefix_is_a_plain_folder_path() {
        let backup = |prefix: &str| {
            format!(
                "{GOOD}[backup]\nendpoint = \"r2.example.com\"\nbucket = \"mail-backup\"\nprefix = \"{prefix}\"\n"
            )
        };
        for good in ["native/", "a/b-2/"] {
            assert_eq!(
                parse(&backup(good))
                    .expect("config")
                    .backup
                    .map(|backup| backup.prefix),
                Some(good.to_owned())
            );
        }
        for bad in ["native", "/native/", "../x/", "a//", "Native/"] {
            assert!(parse(&backup(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn acme_needs_tls_a_known_directory_and_a_zone() {
        let tls = "[tls]\ncertificate = \"/c\"\nkey = \"/k\"\n";
        let acme = |directory: &str, zone: &str| {
            format!("[acme]\ndirectory = \"{directory}\"\nzone_id = \"{zone}\"\n")
        };
        let zone = "0123456789abcdef0123456789abcdef";
        let config = parse(&format!("{GOOD}{tls}{}", acme("staging", zone))).expect("config");
        assert_eq!(
            config.acme.map(|acme| acme.directory),
            Some(AcmeDirectory::Staging)
        );
        assert!(
            parse(&format!("{GOOD}{}", acme("production", zone))).is_err(),
            "no [tls]"
        );
        assert!(parse(&format!("{GOOD}{tls}{}", acme("testing", zone))).is_err());
        assert!(parse(&format!("{GOOD}{tls}{}", acme("production", "zone"))).is_err());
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
        assert_eq!(
            config.submission_listen.map(|address| address.port()),
            Some(587)
        );
        assert_eq!(config.web_listen.map(|address| address.port()), Some(443));
        assert_eq!(
            config.acme.map(|acme| acme.directory),
            Some(AcmeDirectory::Production)
        );
        let update = config.dns_update.expect("dns update");
        assert_eq!(update.record_name, "mail.rsalehin24.me");
    }

    #[test]
    fn the_backup_needs_a_host_and_a_bucket() {
        let good = format!(
            "{GOOD}[backup]\nendpoint = \"abc.r2.cloudflarestorage.com\"\nbucket = \"mail-backup\"\n"
        );
        let backup = parse(&good).expect("config").backup.expect("backup");
        assert_eq!(backup.region, "auto");
        for bad in [
            good.replace("abc.r2", "ABC.r2"),
            good.replace("mail-backup", "Mail_Backup"),
            good.replace("mail-backup", "mb"),
            format!("{good}password = \"x\"\n"),
            format!("{good}region = \"\"\n"),
            format!("{good}region = \"a\\r\\nX-Injected: 1\"\n"),
            format!("{good}region = \"a b\"\n"),
            format!("{good}region = \"{}\"\n", "a".repeat(33)),
        ] {
            assert!(parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_address_update_needs_a_zone_and_a_proper_name() {
        let zone = "0123456789abcdef0123456789abcdef";
        let good = format!("{GOOD}[dns_update]\nzone_id = \"{zone}\"\n");
        let update = parse(&good).expect("config").dns_update.expect("update");
        assert_eq!(update.record_name, "mail.rsalehin24.me");
        let named = format!("{good}record_name = \"imap.rsalehin24.me\"\n");
        let update = parse(&named).expect("config").dns_update.expect("update");
        assert_eq!(update.record_name, "imap.rsalehin24.me");
        for bad in [
            format!(
                "{GOOD}[dns_update]\nzone_id = \"{}\"\n",
                zone.to_uppercase()
            ),
            format!("{GOOD}[dns_update]\nzone_id = \"../x\"\n"),
            format!("{good}record_name = \"Mail.rsalehin24.me\"\n"),
            format!("{good}token = \"x\"\n"),
        ] {
            assert!(parse(&bad).is_err(), "{bad}");
        }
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
