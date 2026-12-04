//! Backups for the server (7.8): the engine `serve` runs daily, and
//! `mailadmin restore-backup --config FILE [--secrets FILE] [--snapshot ID] TARGET_DIR`, which
//! restores into an empty directory and prepares the store to start (sign-in closed until
//! `mailadmin bootstrap`, new UIDVALIDITYs).

use std::error::Error;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use mailadmin_backup::{BackupError, Engine, Objects, Prefixed, back_up_and_record};
use mailadmin_core::Secret;
use mailadmin_net::{
    Bucket, BucketAddress, HttpsClient, HttpsLimits, S3Credentials, trusted_roots,
};
use mailadmin_store::Store;

use crate::config::{self, Backup, Config};
use crate::data_directory;
use crate::secrets::{self, Secrets};
use crate::settings::BackupSecrets;

const USAGE: &str =
    "usage: restore-backup --config FILE [--secrets FILE] [--snapshot ID] TARGET_DIR";
const BACK_UP_USAGE: &str = "usage: back-up --config FILE [--secrets FILE] (server stopped)";
const SNAPSHOT_ID_DIGITS: usize = 12;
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
    let keys = BackupSecrets {
        password: secrets.backup_password.clone().ok_or(needed)?,
        key_id: secrets.r2_access_key_id.clone().ok_or(needed)?,
        secret: secrets.r2_secret_access_key.clone().ok_or(needed)?,
    };
    bucket_with(backup, &keys)
}

/// The bucket with its keys and password.
fn bucket_with(backup: &Backup, keys: &BackupSecrets) -> Result<BucketAndPassword, Box<dyn Error>> {
    let (password, key_id, secret) = (keys.password.clone(), &keys.key_id, keys.secret.clone());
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
    let bucket: Arc<dyn Objects> = Arc::new(Bucket::new(address, credentials, https));
    Ok((Arc::new(Prefixed::new(bucket, &backup.prefix)), password))
}

/// The engine for the saved backup settings.
pub fn engine_with(
    (backup, keys): (&Backup, &BackupSecrets),
    data_directory: &Path,
) -> Result<Engine, Box<dyn Error>> {
    let (objects, password) = bucket_with(backup, keys)?;
    Ok(Engine::new(objects, password, data_directory.to_owned()))
}

/// The engine `[backup]` asks for, if any.
pub fn engine(config: &Config, secrets: &Secrets) -> Result<Option<Engine>, Box<dyn Error>> {
    let Some(backup) = &config.backup else {
        return Ok(None);
    };
    let (objects, password) = bucket(backup, secrets)?;
    let directory = config.data_directory.clone();
    Ok(Some(Engine::new(objects, password, directory)))
}

/// `mailadmin back-up --config FILE [--secrets FILE]`: one backup now, recorded like the daily
/// one. The server must be stopped (the store is opened here), and it must run as the data
/// directory's owner.
pub fn run_back_up(arguments: &[&str]) -> Result<String, Box<dyn Error>> {
    let (config_path, secrets_path) = match arguments {
        ["--config", config] => (*config, None),
        ["--config", config, "--secrets", secrets] => (*config, Some(*secrets)),
        _ => return Err(BACK_UP_USAGE.into()),
    };
    let config = config::load(Path::new(config_path))?;
    data_directory::require_owner(&config.data_directory)?;
    let secrets = secrets::load(&secrets_path.map_or_else(secrets::service_path, Into::into))?;
    let engine = engine(&config, &secrets)?.ok_or("the configuration has no [backup]")?;
    let store = Arc::new(std::sync::Mutex::new(Store::open(&config.data_directory)?));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let report = runtime.block_on(back_up_and_record(&engine, &store, unix_now()))?;
    Ok(format!(
        "snapshot {}: {} files ({} missing), {} new objects ({} bytes), verified: {}, \
         older snapshots removed: {}",
        report.snapshot,
        report.files,
        report.missing,
        report.uploaded_objects,
        report.uploaded_bytes,
        report.verified,
        report.removed_snapshots
    ))
}

/// Runs the command line restore.
pub fn run_restore(arguments: &[&str]) -> Result<String, Box<dyn Error>> {
    let ["--config", config_path, rest @ ..] = arguments else {
        return Err(USAGE.into());
    };
    let (secrets_path, snapshot, target) = options(rest)?;
    // Run as another user (say with `sudo`), the restored files would be unreadable to the
    // server and `bootstrap` would refuse them.
    data_directory::require_owner(Path::new(target))?;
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
    let restored =
        runtime.block_on(engine.restore_prepared(snapshot, Path::new(target), prepare))?;
    Ok(format!(
        "restored snapshot {} ({} files, {} missing) into {target}; sign-in is closed until \
         `mailadmin bootstrap {target}` and re-enrolment",
        restored.snapshot,
        restored.files,
        restored.missing.len()
    ))
}

/// Opens the restored store where it was written and makes it safe to start; a store this
/// program cannot open (a newer schema) fails here, before anything moves into place.
fn prepare(directory: std::path::PathBuf) -> Result<(), BackupError> {
    let failed = |error: mailadmin_store::StoreError| BackupError::Local(error.to_string());
    let mut store = Store::open(&directory).map_err(failed)?;
    store.prepare_restored(unix_now()).map_err(failed)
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
                // Snapshot ids are 12 digits (BACKUP-FORMAT.md); anything else is a typo.
                if id.len() != SNAPSHOT_ID_DIGITS || !id.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err("--snapshot takes a 12-digit snapshot id".into());
                }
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
        for bad in ["../../x", "1796342400", "00179634240a", "0017963424000"] {
            assert!(options(&["--snapshot", bad, "/t"]).is_err(), "{bad}");
        }
    }
}
