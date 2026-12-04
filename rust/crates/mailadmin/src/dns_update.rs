//! The boot address update (7.11): `serve` runs it once at start, and
//! `mailadmin dns-update --config FILE [--secrets FILE] [--dry-run]` runs it by hand.

use std::error::Error;
use std::path::Path;

use mailadmin_net::{
    CloudflareDns, GoogleMetadata, HttpsClient, HttpsLimits, UpdateError, Updated, trusted_roots,
    update_at_start, update_record,
};

use mailadmin_core::Secret;

use crate::config::{self, Config};
use crate::secrets::{self, Secrets};

const USAGE: &str = "usage: dns-update --config FILE [--secrets FILE] [--dry-run]";

/// The metadata server and the zone, ready to update one record.
pub struct Updater {
    metadata: GoogleMetadata,
    zone: CloudflareDns,
    record_name: String,
    /// Names kept on the address too when their record exists (the dashboard's
    /// `admin.mail.<domain>`, R9 10.2); a name without a record is left alone.
    also: Vec<String>,
}

impl Updater {
    /// The updater `config` asks for, if any; it needs the DNS token.
    pub fn from(config: &Config, secrets: &Secrets) -> Result<Option<Self>, Box<dyn Error>> {
        let Some(update) = &config.dns_update else {
            return Ok(None);
        };
        let token = secrets
            .cloudflare_dns_token
            .clone()
            .ok_or("[dns_update] needs cloudflare_dns_token in the secrets file")?;
        Self::from_parts((&update.zone_id, token), &update.record_name).map(Some)
    }

    /// The updater for `record_name` in the zone, with its token.
    pub fn from_parts(
        (zone_id, token): (&str, Secret<String>),
        record_name: &str,
    ) -> Result<Self, Box<dyn Error>> {
        let roots = trusted_roots()?;
        Ok(Self {
            metadata: GoogleMetadata::new(&roots),
            zone: CloudflareDns::new(
                HttpsClient::new(&roots, HttpsLimits::default()),
                zone_id,
                token,
            ),
            record_name: record_name.to_owned(),
            also: Vec::new(),
        })
    }

    /// The same, also keeping `names` on the address where their A record exists.
    #[must_use]
    pub fn with_also(mut self, names: &[String]) -> Self {
        self.also = names.to_vec();
        self
    }

    /// At service start: five attempts 15 s apart; the outcome is logged.
    pub async fn at_start(&self) {
        let _logged = update_at_start((&self.metadata, &self.zone), &self.record_name).await;
        for name in &self.also {
            match update_record((&self.metadata, &self.zone), name, false).await {
                Ok(updated) => {
                    tracing::info!(component = "dns_update", record = %name, outcome = ?updated, "address record checked")
                }
                Err(UpdateError::RecordCount(0)) => {
                    tracing::info!(component = "dns_update", record = %name, "no A record yet; left alone");
                }
                Err(error) => {
                    tracing::warn!(component = "dns_update", record = %name, %error, "address update failed")
                }
            }
        }
    }

    async fn once(&self, dry_run: bool) -> Result<String, Box<dyn Error>> {
        let name = &self.record_name;
        let updated = update_record((&self.metadata, &self.zone), name, dry_run).await?;
        Ok(match updated {
            Updated::Unchanged(address) => format!("{name} already points at {address}"),
            Updated::Changed { from, to } if dry_run => {
                format!("{name} would change from {from} to {to} (dry run)")
            }
            Updated::Changed { from, to } => format!("{name} changed from {from} to {to}"),
        })
    }
}

/// Runs the command line form once.
pub fn run(arguments: &[&str]) -> Result<String, Box<dyn Error>> {
    let (config_path, secrets_path, dry_run) = match arguments {
        ["--config", config, rest @ ..] => {
            let (secrets, dry_run) = options(rest)?;
            (*config, secrets, dry_run)
        }
        _ => return Err(USAGE.into()),
    };
    let config = config::load(Path::new(config_path))?;
    let secrets_path = secrets_path.map_or_else(secrets::service_path, Into::into);
    let secrets = secrets::load(&secrets_path)?;
    let updater =
        Updater::from(&config, &secrets)?.ok_or("the configuration has no [dns_update]")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(updater.once(dry_run))
}

fn options<'a>(rest: &[&'a str]) -> Result<(Option<&'a str>, bool), Box<dyn Error>> {
    match rest {
        [] => Ok((None, false)),
        ["--dry-run"] => Ok((None, true)),
        ["--secrets", path] => Ok((Some(path), false)),
        ["--secrets", path, "--dry-run"] | ["--dry-run", "--secrets", path] => {
            Ok((Some(path), true))
        }
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_take_a_secrets_file_and_a_dry_run_in_either_order() {
        assert_eq!(options(&[]).ok(), Some((None, false)));
        assert_eq!(options(&["--dry-run"]).ok(), Some((None, true)));
        assert_eq!(
            options(&["--dry-run", "--secrets", "/s"]).ok(),
            Some((Some("/s"), true))
        );
        assert_eq!(
            options(&["--secrets", "/s", "--dry-run"]).ok(),
            Some((Some("/s"), true))
        );
        assert!(options(&["--secrets"]).is_err());
        assert!(options(&["--force"]).is_err());
    }
}
