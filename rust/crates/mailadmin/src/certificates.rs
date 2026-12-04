//! The mail host's certificate (7.1, 03 section 7). `[tls]` names the certificate the server
//! starts with; with `[acme]` the server renews it by ACME DNS-01 when 30 days remain
//! (checked a minute after start, then every 12 hours with jitter), keeps the renewed one in
//! `<data_directory>/tls` (owner-only files) and swaps it in without a restart. At start the
//! newer of the two is used. `mailadmin renew-certificate` does the same by hand.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mailadmin_core::Secret;
use mailadmin_net::{
    AcmeClient, AcmeDirectory, CloudflareDns, HttpsClient, HttpsLimits, Issued, TlsSource,
    trusted_roots, write_private,
};

use crate::config::{self, Config};
use crate::secrets::{self, Secrets};

const USAGE: &str = "usage: renew-certificate --config FILE [--secrets FILE] [--force]\n\
                     (run as the service user, so the files it writes stay readable to the service)";
const RENEW_WHEN_DAYS_LEFT: i64 = 30;
const DAY_SECONDS: i64 = 86_400;
const FIRST_CHECK: Duration = Duration::from_secs(60);
const CHECK_EVERY: Duration = Duration::from_secs(12 * 60 * 60);
const MAX_JITTER_SECONDS: u64 = 60 * 60;
const DIRECTORY: &str = "tls";
/// The name in a throwaway certificate; browsers warn about it either way.
const THROWAWAY_NAME: &str = "mailadmin-setup";
const CHAIN: &str = "chain.pem";
const KEY: &str = "key.pem";

/// What a renewal is made from.
pub struct RenewalParts<'a> {
    /// Let's Encrypt staging or production.
    pub service: AcmeDirectory,
    /// The Cloudflare zone and its DNS-edit token.
    pub cloudflare: (&'a str, Secret<String>),
    /// The certificate's host name.
    pub host: &'a str,
    /// Where `tls/` lives.
    pub data_directory: &'a Path,
}

/// Everything a renewal needs.
pub struct Renewal {
    client: AcmeClient,
    dns: CloudflareDns,
    host: String,
    tls: Arc<TlsSource>,
    directory: PathBuf,
}

impl Renewal {
    /// The renewal `config` asks for, if any; it needs the DNS token.
    pub fn from(
        config: &Config,
        secrets: &Secrets,
        tls: Arc<TlsSource>,
    ) -> Result<Option<Self>, Box<dyn Error>> {
        let Some(acme) = &config.acme else {
            return Ok(None);
        };
        let token = secrets
            .cloudflare_dns_token
            .clone()
            .ok_or("[acme] needs cloudflare_dns_token in the secrets file")?;
        let parts = RenewalParts {
            service: acme.directory,
            cloudflare: (&acme.zone_id, token),
            host: &config
                .site
                .as_ref()
                .ok_or("[acme] needs hostname")?
                .hostname,
            data_directory: &config.data_directory,
        };
        Self::from_parts(parts, tls).map(Some)
    }

    /// The renewal for `parts.host` with the zone and token in `parts`.
    pub fn from_parts(
        parts: RenewalParts<'_>,
        tls: Arc<TlsSource>,
    ) -> Result<Self, Box<dyn Error>> {
        let roots = trusted_roots()?;
        let https = HttpsClient::new(&roots, HttpsLimits::default());
        let directory = parts.data_directory.join(DIRECTORY);
        let (zone_id, token) = parts.cloudflare;
        Ok(Self {
            client: AcmeClient::new(https.clone(), parts.service, &directory),
            dns: CloudflareDns::new(https, zone_id, token),
            host: parts.host.to_owned(),
            tls,
            directory,
        })
    }

    /// Days left on the certificate being served.
    fn days_left(&self, now: i64) -> Option<i64> {
        self.tls.expiry().map(|expiry| (expiry - now) / DAY_SECONDS)
    }

    /// Renews when fewer than 30 days remain (or always with `force`); `true` when it did.
    pub async fn renew_if_due(&self, now: i64, force: bool) -> Result<bool, Box<dyn Error>> {
        let due = self
            .days_left(now)
            .is_none_or(|days| days < RENEW_WHEN_DAYS_LEFT);
        if !(due || force) {
            return Ok(false);
        }
        create_private_directory(&self.directory)?;
        let issued = self.client.issue(&self.host, &self.dns).await?;
        save(&self.directory, &issued)?;
        self.tls.replace(
            issued.chain_pem.as_bytes(),
            issued.key_pem.expose().as_bytes(),
        )?;
        Ok(true)
    }
}

/// A certificate to serve, with the fingerprint of a throwaway one.
pub type Serving = (Arc<TlsSource>, Option<String>);

/// The certificate to serve and, for a throwaway one, its fingerprint: `[tls]` (or the
/// longer-lasting one kept in `<data_directory>/tls`), else the kept one, else, while setup is
/// not finished (`throwaway_allowed`), a self-signed one made now (R9 10.2).
pub fn serving_certificate(
    config: &crate::config::Config,
    throwaway_allowed: bool,
) -> Result<Option<Serving>, Box<dyn Error>> {
    if let Some(tls) = &config.tls {
        let source = crate::serve::load_tls(tls)?;
        adopt_saved(&config.data_directory, &source);
        return Ok(Some((source, None)));
    }
    let directory = config.data_directory.join(DIRECTORY);
    if let (Ok(chain), Ok(key)) = (
        std::fs::read(directory.join(CHAIN)),
        std::fs::read(directory.join(KEY)),
    ) {
        return Ok(Some((Arc::new(TlsSource::from_pem(&chain, &key)?), None)));
    }
    if !throwaway_allowed {
        return Ok(None);
    }
    let (source, fingerprint) = mailadmin_net::self_signed(THROWAWAY_NAME)?;
    Ok(Some((Arc::new(source), Some(fingerprint))))
}

/// At start: serves the certificate kept in `<data_directory>/tls` instead of `[tls]`'s when
/// it lasts longer. A broken saved pair is ignored (and logged): `[tls]` still works.
pub fn adopt_saved(data_directory: &Path, tls: &TlsSource) {
    let directory = data_directory.join(DIRECTORY);
    let (Ok(chain), Ok(key)) = (
        std::fs::read(directory.join(CHAIN)),
        std::fs::read(directory.join(KEY)),
    ) else {
        return;
    };
    let saved = match TlsSource::from_pem(&chain, &key) {
        Ok(saved) => saved,
        Err(error) => {
            tracing::warn!(component = "certificates", %error, "the saved certificate is unusable");
            return;
        }
    };
    if saved.expiry() > tls.expiry()
        && let Err(error) = tls.replace(&chain, &key)
    {
        tracing::warn!(component = "certificates", %error, "the saved certificate is unusable");
    }
}

/// Checks a minute after start and then every 12 hours (with up to an hour of jitter) until
/// `shutdown` completes; failures are logged, and the certificate monitor alerts as expiry
/// nears.
pub async fn renew_certificates(renewal: Renewal, shutdown: impl std::future::Future<Output = ()>) {
    tokio::pin!(shutdown);
    let mut pause = FIRST_CHECK;
    loop {
        tokio::select! {
            () = &mut shutdown => return,
            () = tokio::time::sleep(pause) => {}
        }
        match renewal.renew_if_due(now(), false).await {
            Ok(true) => tracing::info!(component = "certificates", "certificate renewed"),
            Ok(false) => {}
            Err(error) => tracing::warn!(component = "certificates", %error, "renewal failed"),
        }
        pause = CHECK_EVERY + jitter();
    }
}

/// `mailadmin renew-certificate --config FILE [--secrets FILE] [--force]`.
pub fn run(arguments: &[&str]) -> Result<String, Box<dyn Error>> {
    let (config_path, secrets_path, force) = match arguments {
        ["--config", config] => (*config, None, false),
        ["--config", config, "--force"] => (*config, None, true),
        ["--config", config, "--secrets", secrets] => (*config, Some(*secrets), false),
        ["--config", config, "--secrets", secrets, "--force"] => (*config, Some(*secrets), true),
        _ => return Err(USAGE.into()),
    };
    let config = config::load(Path::new(config_path))?;
    let secrets = secrets::load(&secrets_path.map_or_else(secrets::service_path, Into::into))?;
    let tls_file = config
        .tls
        .as_ref()
        .ok_or("the configuration has no [tls]")?;
    let tls = crate::serve::load_tls(tls_file)?;
    adopt_saved(&config.data_directory, &tls);
    let renewal = Renewal::from(&config, &secrets, Arc::clone(&tls))?
        .ok_or("the configuration has no [acme]")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let renewed = runtime.block_on(renewal.renew_if_due(now(), force))?;
    let days = renewal.days_left(now()).unwrap_or_default();
    Ok(if renewed {
        format!("renewed: {days} days left; the running server takes it at its next check or start")
    } else {
        format!("not due: {days} days left")
    })
}

fn create_private_directory(directory: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))
}

/// The key first: a chain without its key is never left behind.
fn save(directory: &Path, issued: &Issued) -> std::io::Result<()> {
    write_private(&directory.join(KEY), issued.key_pem.expose().as_bytes())?;
    write_private(&directory.join(CHAIN), issued.chain_pem.as_bytes())
}

fn jitter() -> Duration {
    use aws_lc_rs::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0_u8; 2];
    let seconds = SystemRandom::new().fill(&mut bytes).map_or(0, |()| {
        u64::from(u16::from_be_bytes(bytes)) % MAX_JITTER_SECONDS
    });
    Duration::from_secs(seconds)
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(directory: &Path, days: u32) -> (Vec<u8>, Vec<u8>) {
        let (chain, key) = (directory.join("c.pem"), directory.join("k.pem"));
        let status = std::process::Command::new("/usr/bin/openssl")
            .args([
                "req",
                "-x509",
                "-newkey",
                "ec",
                "-nodes",
                "-days",
                &days.to_string(),
            ])
            .args([
                "-pkeyopt",
                "ec_paramgen_curve:prime256v1",
                "-subj",
                "/CN=mail.rsalehin24.me",
            ])
            .arg("-keyout")
            .arg(&key)
            .arg("-out")
            .arg(&chain)
            .stderr(std::process::Stdio::null())
            .status()
            .expect("openssl");
        assert!(status.success());
        (
            std::fs::read(chain).expect("chain"),
            std::fs::read(key).expect("key"),
        )
    }

    #[test]
    fn the_longer_lasting_saved_certificate_is_served_and_a_shorter_one_is_not() {
        let data = tempfile::tempdir().expect("data");
        let work = tempfile::tempdir().expect("work");
        let (chain, key) = pair(work.path(), 10);
        let tls = TlsSource::from_pem(&chain, &key).expect("tls");
        let started = tls.expiry();
        adopt_saved(data.path(), &tls);
        assert_eq!(tls.expiry(), started, "nothing saved yet");

        create_private_directory(&data.path().join(DIRECTORY)).expect("directory");
        let (longer_chain, longer_key) = pair(work.path(), 80);
        let issued = Issued {
            chain_pem: String::from_utf8(longer_chain).expect("utf-8"),
            key_pem: mailadmin_core::Secret::new(String::from_utf8(longer_key).expect("utf-8")),
        };
        save(&data.path().join(DIRECTORY), &issued).expect("save");
        adopt_saved(data.path(), &tls);
        assert!(tls.expiry() > started, "the saved one lasts longer");

        let (short_chain, short_key) = pair(work.path(), 90);
        let fresh = TlsSource::from_pem(&short_chain, &short_key).expect("tls");
        let kept = fresh.expiry();
        adopt_saved(data.path(), &fresh);
        assert_eq!(
            fresh.expiry(),
            kept,
            "a saved certificate that ends sooner is not used"
        );
    }

    #[test]
    fn the_saved_files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;
        let data = tempfile::tempdir().expect("data");
        let directory = data.path().join(DIRECTORY);
        create_private_directory(&directory).expect("directory");
        let issued = Issued {
            chain_pem: "chain".to_owned(),
            key_pem: mailadmin_core::Secret::new("key".to_owned()),
        };
        save(&directory, &issued).expect("save");
        let mode = |path: &Path| {
            std::fs::metadata(path)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode(&directory), 0o700);
        assert_eq!(mode(&directory.join(KEY)), 0o600);
        assert_eq!(mode(&directory.join(CHAIN)), 0o600);
    }
}
