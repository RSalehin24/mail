//! Message files: written to `tmp/`, synced, then renamed into the account's directory.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use aws_lc_rs::rand::{SecureRandom, SystemRandom};

use crate::StoreError;

const NAME_BYTES: usize = 16;
const PRIVATE_DIRECTORY: u32 = 0o700;
const PRIVATE_FILE: u32 = 0o600;

/// The directory tree holding message bodies.
#[derive(Debug)]
pub(crate) struct Files {
    root: PathBuf,
}

impl Files {
    /// Creates the tree below `data_directory` if needed.
    pub(crate) fn open(data_directory: &Path) -> Result<Self, StoreError> {
        let files = Self {
            root: data_directory.join("mail"),
        };
        create_private_directory(&files.temporary())?;
        sync_directory(data_directory)?;
        Ok(files)
    }

    fn temporary(&self) -> PathBuf {
        self.root.join("tmp")
    }

    fn account(&self, account: i64) -> PathBuf {
        self.root.join(account.to_string())
    }

    /// The path of a recorded message; `file` is the stored relative name.
    pub(crate) fn path(&self, file: &str) -> PathBuf {
        self.root.join(file)
    }

    /// Step 1 of a delivery: a new, synced file in `tmp/`. Returns its bare name.
    pub(crate) fn stage(&self, bytes: &[u8]) -> Result<String, StoreError> {
        let name = random_name()?;
        let path = self.temporary().join(&name);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(PRIVATE_FILE)
            .open(&path)?;
        let written = file.write_all(bytes).and_then(|()| file.sync_all());
        if let Err(error) = written {
            let _ = fs::remove_file(&path);
            return Err(error.into());
        }
        Ok(name)
    }

    /// Step 2: moves a staged file into the account directory and syncs both directories.
    /// Returns the relative name to record.
    pub(crate) fn publish(&self, name: &str, account: i64) -> Result<String, StoreError> {
        let directory = self.account(account);
        create_private_directory(&directory)?;
        fs::rename(self.temporary().join(name), directory.join(name))?;
        sync_directory(&directory)?;
        sync_directory(&self.root)?;
        Ok(format!("{account}/{name}"))
    }

    /// Removes a file that is no longer, or was never, recorded.
    pub(crate) fn remove(&self, file: &str) -> Result<(), StoreError> {
        match fs::remove_file(self.path(file)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// Relative names of every file on disk, staged ones included (`tmp/...`).
    pub(crate) fn list(&self) -> Result<Vec<String>, StoreError> {
        let mut found = Vec::new();
        for directory in fs::read_dir(&self.root)? {
            let directory = directory?;
            let prefix = directory.file_name().to_string_lossy().into_owned();
            for entry in fs::read_dir(directory.path())? {
                found.push(format!("{prefix}/{}", entry?.file_name().to_string_lossy()));
            }
        }
        Ok(found)
    }
}

fn create_private_directory(path: &Path) -> Result<(), StoreError> {
    DirBuilder::new()
        .recursive(true)
        .mode(PRIVATE_DIRECTORY)
        .create(path)?;
    Ok(())
}

fn sync_directory(path: &Path) -> Result<(), StoreError> {
    File::open(path)?.sync_all()?;
    Ok(())
}

fn random_name() -> Result<String, StoreError> {
    let mut bytes = [0_u8; NAME_BYTES];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| StoreError::Random)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}
