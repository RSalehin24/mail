//! Restoring a snapshot into an empty data directory (02 section 11 step 5): every file
//! rebuilt from its chunks, each checked against its id and the file against its size. The
//! caller then opens the store and closes sign-in until the owner re-enrols.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Component, Path};

use crate::BackupError;
use crate::engine::{Engine, blocking, local};
use crate::manifest::FileEntry;

const PRIVATE_DIRECTORY: u32 = 0o700;
const PRIVATE_FILE: u32 = 0o600;

/// What a restore wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    /// The snapshot restored.
    pub snapshot: String,
    /// Files written.
    pub files: usize,
    /// Files the snapshot already lacked.
    pub missing: Vec<String>,
}

impl Engine {
    /// Restores snapshot `id` (the newest with `None`) into `target`, which must be empty.
    pub async fn restore(&self, id: Option<&str>, target: &Path) -> Result<Restored, BackupError> {
        let empty = fs::read_dir(target).map_err(local)?.next().is_none();
        if !empty {
            return Err(BackupError::Local(format!(
                "{} is not empty",
                target.display()
            )));
        }
        let vault = self.vault().await?;
        let id = match id {
            Some(id) => id.to_owned(),
            None => self
                .latest()
                .await?
                .ok_or_else(|| BackupError::Storage("no snapshot".to_owned()))?,
        };
        let manifest = self.manifest(&vault, &id).await?;
        for file in &manifest.files {
            let mut bytes = Vec::new();
            for chunk in &file.chunks {
                bytes.extend(self.chunk(&vault, chunk).await?);
            }
            write_file(target, file, bytes).await?;
        }
        Ok(Restored {
            snapshot: manifest.id,
            files: manifest.files.len(),
            missing: manifest.missing,
        })
    }
}

/// Writes one restored file below `target`, synced; refuses a path that leaves `target`.
async fn write_file(target: &Path, file: &FileEntry, bytes: Vec<u8>) -> Result<(), BackupError> {
    let relative = Path::new(&file.path);
    let inside = relative
        .components()
        .all(|component| matches!(component, Component::Normal(_)));
    let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if !inside || size != file.size {
        return Err(BackupError::Damaged);
    }
    let path = target.join(relative);
    blocking(move || {
        if let Some(parent) = path.parent() {
            DirBuilder::new()
                .recursive(true)
                .mode(PRIVATE_DIRECTORY)
                .create(parent)
                .map_err(local)?;
        }
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(PRIVATE_FILE)
            .open(&path)
            .map_err(local)?;
        output.write_all(&bytes).map_err(local)?;
        output.sync_all().map_err(local)
    })
    .await
}
