//! `mailadmin check-config --config FILE [--secrets FILE]` (02 section 9): reads both files the
//! way `serve` does and checks what can be checked without starting the server: unknown keys
//! and bad values (the loaders refuse them), the certificate and its key, the secrets every
//! enabled part needs, and the data directory with its sealing keys. Changes nothing and never
//! prints a secret.

use std::error::Error;
use std::path::Path;

use mailadmin_web::SecretKeys;

use crate::config::{self, Config};
use crate::dns_update::Updater;
use crate::secrets::{self, Secrets};
use crate::{backups, serve};

const USAGE: &str = "usage: check-config --config FILE [--secrets FILE]";
const DAY_SECONDS: i64 = 86_400;
/// Fewer days than this left on the certificate is reported as a problem.
const CERTIFICATE_MINIMUM_DAYS: i64 = 14;

/// Runs every check; the report lists what passed, the error names what did not.
pub fn run(arguments: &[&str]) -> Result<String, Box<dyn Error>> {
    let (config_path, secrets_path) = match arguments {
        ["--config", config] => (*config, None),
        ["--config", config, "--secrets", secrets] => (*config, Some(*secrets)),
        _ => return Err(USAGE.into()),
    };
    let config = config::load(Path::new(config_path))?;
    let mut report = vec![format!("ok: {config_path}")];
    let secrets = load_secrets(&config, secrets_path)?;
    if Updater::from(&config, &secrets)?.is_some() {
        report.push("ok: [dns_update] has its Cloudflare token".to_owned());
    }
    if backups::engine(&config, &secrets)?.is_some() {
        report.push("ok: [backup] has its password and R2 key".to_owned());
    }
    if let Some(tls) = &config.tls {
        report.push(certificate(tls, now())?);
    }
    if config.acme.is_some() {
        secrets
            .cloudflare_dns_token
            .as_ref()
            .ok_or("[acme] needs cloudflare_dns_token in the secrets file")?;
        report.push("ok: [acme] has its Cloudflare token".to_owned());
    }
    report.push(data_directory(&config)?);
    Ok(report.join("\n"))
}

/// The secrets file, read when a part needs it or when one was named.
fn load_secrets(config: &Config, path: Option<&str>) -> Result<Secrets, Box<dyn Error>> {
    let needed = config.dns_update.is_some() || config.backup.is_some() || config.acme.is_some();
    match (path, needed) {
        (Some(path), _) => secrets::load(Path::new(path)),
        (None, true) => secrets::load(&secrets::service_path()),
        (None, false) => Ok(Secrets::default()),
    }
}

fn certificate(tls: &config::Tls, now: i64) -> Result<String, Box<dyn Error>> {
    let source = serve::load_tls(tls)?;
    let expiry = source
        .expiry()
        .ok_or("the certificate has no readable expiry")?;
    let days = (expiry - now) / DAY_SECONDS;
    if days < CERTIFICATE_MINIMUM_DAYS {
        return Err(format!("the certificate expires in {days} days").into());
    }
    Ok(format!("ok: certificate and key match, {days} days left"))
}

/// The data directory exists; with the dashboard on, `mailadmin bootstrap` has made its keys.
fn data_directory(config: &Config) -> Result<String, Box<dyn Error>> {
    let directory = &config.data_directory;
    if !directory.is_dir() {
        return Err(format!("data_directory {} does not exist", directory.display()).into());
    }
    if config.web_listen.is_some() {
        SecretKeys::load(directory).map_err(|error| {
            format!("[web] needs the sealing keys ({error}); run `mailadmin bootstrap` first")
        })?;
    }
    Ok(format!("ok: data directory {}", directory.display()))
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
        .unwrap_or_default()
}
