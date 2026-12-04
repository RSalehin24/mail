//! Restoring a snapshot into an empty data directory (02 section 11 step 5): every file
//! rebuilt chunk by chunk, each chunk checked against its id and the file against its size.
//! Files go to `.incoming/` first; the caller's `prepare` (open the store, `prepare_restored`)
//! runs there too, and only then does everything move into place. So a failed restore, or a
//! snapshot this program cannot open, leaves the target empty for a retry. A `.incoming/` left
//! by a killed restore is cleared by the next one.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Component, Path, PathBuf};

use crate::engine::{Engine, blocking, local, unix_now};
use crate::manifest::FileEntry;
use crate::{BackupError, Vault};

const PRIVATE_DIRECTORY: u32 = 0o700;
const PRIVATE_FILE: u32 = 0o600;
const INCOMING: &str = ".incoming";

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
        self.restore_prepared(id, target, |_| Ok(())).await
    }

    /// As `restore`, with `prepare` run on the restored files before they move into `target`;
    /// if it fails, nothing moves.
    pub async fn restore_prepared(
        &self,
        id: Option<&str>,
        target: &Path,
        prepare: impl FnOnce(PathBuf) -> Result<(), BackupError> + Send + 'static,
    ) -> Result<Restored, BackupError> {
        let _running = self.exclusive().await;
        require_empty(target)?;
        let vault = self.vault().await?;
        let id = match id {
            Some(id) => id.to_owned(),
            None => self
                .latest(unix_now())
                .await?
                .ok_or_else(|| BackupError::Storage("no snapshot".to_owned()))?,
        };
        let manifest = self.manifest(&vault, &id).await?;
        let incoming = target.join(INCOMING);
        let written = self.write_all(&vault, &manifest.files, &incoming).await;
        let prepared = match written {
            Ok(()) => {
                blocking({
                    let incoming = incoming.clone();
                    move || prepare(incoming)
                })
                .await
            }
            Err(error) => Err(error),
        };
        let moved = prepared.and_then(|()| move_into_place(&incoming, target));
        if let Err(error) = moved {
            let _ = fs::remove_dir_all(&incoming);
            return Err(error);
        }
        Ok(Restored {
            snapshot: manifest.id,
            files: manifest.files.len(),
            missing: manifest.missing,
        })
    }

    async fn write_all(
        &self,
        vault: &Vault,
        files: &[FileEntry],
        incoming: &Path,
    ) -> Result<(), BackupError> {
        for file in files {
            let path = inside(incoming, &file.path)?;
            let mut output = create(path).await?;
            let mut size = 0_u64;
            for chunk in &file.chunks {
                let bytes = self.chunk(vault, chunk).await?;
                size += u64::try_from(bytes.len()).unwrap_or(u64::MAX);
                output = append(output, bytes).await?;
            }
            if size != file.size {
                return Err(BackupError::Damaged);
            }
            blocking(move || output.sync_all().map_err(local)).await?;
        }
        Ok(())
    }
}

/// Refuses a target that is missing or holds anything but a `.incoming/` from a killed restore,
/// which it removes.
fn require_empty(target: &Path) -> Result<(), BackupError> {
    let shown = target.display();
    let entries = fs::read_dir(target)
        .map_err(|error| BackupError::Local(format!("cannot use {shown}: {error}")))?;
    let names = entries
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(local)?;
    match names.as_slice() {
        [] => Ok(()),
        [only] if only == INCOMING => fs::remove_dir_all(target.join(INCOMING)).map_err(local),
        _ => Err(BackupError::Local(format!("{shown} is not empty"))),
    }
}

/// `relative` below `root`, refusing a path that would leave it.
fn inside(root: &Path, relative: &str) -> Result<PathBuf, BackupError> {
    let path = Path::new(relative);
    let normal = path
        .components()
        .all(|component| matches!(component, Component::Normal(_)));
    if normal && !relative.is_empty() {
        Ok(root.join(path))
    } else {
        Err(BackupError::Damaged)
    }
}

async fn create(path: PathBuf) -> Result<File, BackupError> {
    blocking(move || {
        if let Some(parent) = path.parent() {
            DirBuilder::new()
                .recursive(true)
                .mode(PRIVATE_DIRECTORY)
                .create(parent)
                .map_err(local)?;
        }
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(PRIVATE_FILE)
            .open(&path)
            .map_err(local)
    })
    .await
}

async fn append(mut file: File, bytes: Vec<u8>) -> Result<File, BackupError> {
    blocking(move || {
        file.write_all(&bytes).map_err(local)?;
        Ok(file)
    })
    .await
}

/// Moves everything in `incoming` up into `target`, then removes `incoming`.
fn move_into_place(incoming: &Path, target: &Path) -> Result<(), BackupError> {
    for entry in fs::read_dir(incoming).map_err(local)? {
        let entry = entry.map_err(local)?;
        fs::rename(entry.path(), target.join(entry.file_name())).map_err(local)?;
    }
    fs::remove_dir(incoming).map_err(local)?;
    File::open(target)
        .and_then(|directory| directory.sync_all())
        .map_err(local)
}
