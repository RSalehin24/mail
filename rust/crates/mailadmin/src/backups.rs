//! Backups for the server (7.8): the engine `serve` runs daily, and
//! `mailadmin restore-backup --config FILE [--secrets FILE] [--snapshot ID] TARGET_DIR`, which
//! restores into an empty directory and prepares the store to start (sign-in closed until
//! `mailadmin bootstrap`, new UIDVALIDITYs).

use std::error::Error;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mailadmin_backup::{Engine, Objects};
use mailadmin_core::Secret;
use mailadmin_net::{
    Bucket, BucketAddress, HttpsClient, HttpsLimits, S3Credentials, trusted_roots,
};
use mailadmin_store::Store;

use crate::config::{self, Backup, Config};
use crate::secrets::{self, Secrets};

const USAGE: &str =
    "usage: restore-backup --config FILE [--secrets FILE] [--snapshot ID] TARGET_DIR";
/// A 4 MiB chunk or a 1,000-key listing fits; a slow link gets two minutes.
const BUCKET_LIMITS: HttpsLimits = HttpsLimits {
    total: Duration::from_secs(120),
    reply_bytes: 8 * 1024 * 1024,
};

/// The bucket and the password that seals what goes into it.
type BucketAndPassword = (Arc<dyn Objects>, Secret<String>);

/// The bucket `[backup]` names, with the keys from the secrets file.
fn bucket(backup: &Backup, secrets: &Secrets) -> Result<BucketAndPassword, Box<dyn Error>> {
    let needed = "[backup] needs backup_password, r2_access_key_id and r2_secret_access_key";
    let password = secrets.backup_password.clone().ok_or(needed)?;
    let key_id = secrets.r2_access_key_id.clone().ok_or(needed)?;
    let secret = secrets.r2_secret_access_key.clone().ok_or(needed)?;
    let address = BucketAddress {
        endpoint: backup.endpoint.clone(),
        bucket: backup.bucket.clone(),
        region: backup.region.clone(),
    };
    let credentials = S3Credentials {
        access_key_id: key_id.expose().clone(),
        secret_access_key: secret,
    };
    let https = HttpsClient::new(&*trusted_roots()?, BUCKET_LIMITS);
    Ok((Arc::new(Bucket::new(address, credentials, https)), password))
}

/// The engine `[backup]` asks for, if any.
pub fn engine(
    config: &Config,
    secrets: &Secrets,
    store: &Arc<Mutex<Store>>,
) -> Result<Option<Engine>, Box<dyn Error>> {
    let Some(backup) = &config.backup else {
        return Ok(None);
    };
    let (objects, password) = bucket(backup, secrets)?;
    let parts = (config.data_directory.clone(), Arc::clone(store));
    Ok(Some(Engine::new(objects, password, parts)))
}

/// Runs the command line restore.
pub fn run_restore(arguments: &[&str]) -> Result<String, Box<dyn Error>> {
    let ["--config", config_path, rest @ ..] = arguments else {
        return Err(USAGE.into());
    };
    let (secrets_path, snapshot, target) = options(rest)?;
    let config = config::load(Path::new(config_path))?;
    let backup = config
        .backup
        .as_ref()
        .ok_or("the configuration has no [backup]")?;
    let secrets_path = secrets_path.map_or_else(secrets::service_path, Into::into);
    let secrets = secrets::load(&secrets_path)?;
    let (objects, password) = bucket(backup, &secrets)?;
    let engine = Engine::for_restore(objects, password);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let restored = runtime.block_on(engine.restore(snapshot, Path::new(target)))?;
    let mut store = Store::open(Path::new(target))?;
    store.prepare_restored(unix_now())?;
    Ok(format!(
        "restored snapshot {} ({} files, {} missing) into {target}; sign-in is closed until \
         `mailadmin bootstrap {target}` and re-enrolment",
        restored.snapshot,
        restored.files,
        restored.missing.len()
    ))
}

type Options<'a> = (Option<&'a str>, Option<&'a str>, &'a str);

fn options<'a>(rest: &[&'a str]) -> Result<Options<'a>, Box<dyn Error>> {
    let (mut secrets, mut snapshot) = (None, None);
    let mut remaining = rest;
    loop {
        match remaining {
            ["--secrets", path, tail @ ..] => {
                secrets = Some(*path);
                remaining = tail;
            }
            ["--snapshot", id, tail @ ..] => {
                snapshot = Some(*id);
                remaining = tail;
            }
            // A flag left without its value is not a directory.
            [target] if !target.starts_with("--") => return Ok((secrets, snapshot, target)),
            _ => return Err(USAGE.into()),
        }
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_take_secrets_and_a_snapshot_before_the_target() {
        assert_eq!(options(&["/t"]).ok(), Some((None, None, "/t")));
        assert_eq!(
            options(&["--snapshot", "001796342400", "--secrets", "/s", "/t"]).ok(),
            Some((Some("/s"), Some("001796342400"), "/t"))
        );
        assert!(options(&[]).is_err());
        assert!(options(&["/t", "/u"]).is_err());
        assert!(options(&["--snapshot"]).is_err());
    }
}
