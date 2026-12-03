//! `mailadmin restore-mailbox DATA_DIR ID`: puts a deleted mailbox back from its archive
//! (7.10, D-210). The store is locked while the server runs, so this works with it stopped.
//! The mailbox comes back without a password; the owner sets one in the dashboard.

use std::error::Error;
use std::path::Path;

use mailadmin_web::SecretKeys;
use mailadmin_web::recovery::archive_purpose;

use crate::data_directory;

/// Runs `DATA_DIR ID`.
pub fn run(arguments: &[&str]) -> Result<String, Box<dyn Error>> {
    let [directory, id] = arguments else {
        return Err("usage: restore-mailbox DATA_DIR ID".into());
    };
    let mut store = data_directory::open_existing(directory)?;
    let keys = SecretKeys::load(Path::new(directory))?;
    let now = unix_now();
    let (record, sealed) = store.recovery_archive(id, now)?;
    let plain = keys
        .open_bytes(&sealed, &archive_purpose(id))
        .map_err(|_| "the archive cannot be opened with this server's keys")?;
    let address = store.restore_mailbox(id, &plain, now)?;
    Ok(format!(
        "restored {address} (deleted {}); set its password with Reset Password in the dashboard",
        record.deleted_at
    ))
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
        .unwrap_or_default()
}
