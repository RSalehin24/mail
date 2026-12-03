//! Native encrypted backups to R2 (7.8, D-142, 02-ARCHITECTURE section 11). The format is
//! described in `docs/plan/BACKUP-FORMAT.md`.

mod vault;

pub use vault::{BackupError, Vault, VaultConfig};
