//! Native encrypted backups to R2 (7.8, D-142, 02-ARCHITECTURE section 11). The format is
//! described in `docs/plan/BACKUP-FORMAT.md`.

mod engine;
mod manifest;
mod objects;
mod restore;
mod schedule;
mod vault;

pub use engine::{BackupReport, Engine};
pub use manifest::{FileEntry, MANIFEST_FORMAT, Manifest};
pub use objects::{Objects, Pending, Prefixed};
pub use restore::Restored;
pub use schedule::{back_up_and_record, run_backups};
pub use vault::{BackupError, Vault, VaultConfig};

#[cfg(test)]
mod tests;
