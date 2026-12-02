//! Message files: written to `tmp/`, synced, then renamed into the mailbox's directory, which
//! is named by the address so that a file's owner is known even without the database.
//! Files the database does not know are moved to `quarantine/`, never deleted.
//! Outbound messages wait in `queue/`, staged the same way.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use mailadmin_core::{Address, hex};

use crate::StoreError;

const NAME_BYTES: usize = 16;
const TEMPORARY: &str = "tmp";
const PRIVATE_DIRECTORY: u32 = 0o700;
const PRIVATE_FILE: u32 = 0o600;

/// What is on disk below `mail/`.
#[derive(Debug, Default)]
pub(crate) struct Listing {
    /// Relative names of message files, staged ones included (`tmp/...`).
    pub(crate) files: Vec<String>,
    /// Entries the store did not create: links, stray files and directories. Never touched.
    pub(crate) unexpected: Vec<String>,
}

/// The directory tree holding message bodies, and the quarantine beside it.
#[derive(Debug)]
pub(crate) struct Files {
    root: PathBuf,
    queue: PathBuf,
    quarantine: PathBuf,
}

/// Where a queued file is set aside in quarantine: never a mailbox address, so a restore
/// has to be told whose INBOX to put it in.
const QUEUE_IN_QUARANTINE: &str = "queue";

impl Files {
    /// Creates the tree below `data_directory` if needed.
    pub(crate) fn open(data_directory: &Path) -> Result<Self, StoreError> {
        let files = Self {
            root: data_directory.join("mail"),
            queue: data_directory.join("queue"),
            quarantine: data_directory.join("quarantine"),
        };
        create_private_directory(&files.temporary())?;
        create_private_directory(&files.queue)?;
        create_private_directory(&files.quarantine)?;
        sync_directory(&files.root)?;
        sync_directory(data_directory)?;
        Ok(files)
    }

    fn temporary(&self) -> PathBuf {
        self.root.join(TEMPORARY)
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

    /// Step 2: moves a staged file into the mailbox directory and syncs both directories.
    /// Returns the relative name to record. A failure leaves nothing behind.
    pub(crate) fn publish(&self, name: &str, mailbox: &str) -> Result<String, StoreError> {
        let file = format!("{mailbox}/{name}");
        let moved = self.move_into_mailbox(name, mailbox);
        if moved.is_err() {
            // Not acknowledged; a leftover that cannot be removed now is quarantined by repair.
            let _ = fs::remove_file(self.temporary().join(name));
            let _ = fs::remove_file(self.path(&file));
        }
        moved.map(|()| file)
    }

    fn move_into_mailbox(&self, name: &str, mailbox: &str) -> Result<(), StoreError> {
        let directory = self.root.join(mailbox);
        create_private_directory(&directory)?;
        fs::rename(self.temporary().join(name), directory.join(name))?;
        sync_directory(&directory)?;
        sync_directory(&self.root)
    }

    /// Moves a staged file into `queue/` and syncs both directories. A failure leaves nothing
    /// behind that repair would not set aside.
    pub(crate) fn publish_outbound(&self, name: &str) -> Result<(), StoreError> {
        let moved = fs::rename(self.temporary().join(name), self.queue.join(name))
            .map_err(StoreError::from)
            .and_then(|()| sync_directory(&self.queue))
            .and_then(|()| sync_directory(&self.temporary()));
        if moved.is_err() {
            let _ = fs::remove_file(self.temporary().join(name));
            let _ = fs::remove_file(self.queue.join(name));
        }
        moved
    }

    /// The path of a queued message; `name` is the stored bare name.
    pub(crate) fn outbound_path(&self, name: &str) -> PathBuf {
        self.queue.join(name)
    }

    /// Removes a queued file no row needs any more.
    pub(crate) fn remove_outbound(&self, name: &str) -> Result<(), StoreError> {
        match fs::remove_file(self.queue.join(name)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => sync_directory(&self.queue),
        }
    }

    /// The bare names of the files in `queue/`, and entries the store did not create.
    pub(crate) fn list_outbound(&self) -> Result<Listing, StoreError> {
        let mut listing = Listing::default();
        list_directory(&self.queue, "", &mut listing)?;
        Ok(listing)
    }

    /// Sets an unrecorded queued file aside as `queue/<name>` in quarantine.
    pub(crate) fn quarantine_outbound(&self, name: &str) -> Result<(), StoreError> {
        let relative = format!("{QUEUE_IN_QUARANTINE}/{name}");
        self.set_aside(&self.queue.join(name), &relative)
    }

    /// Gives a message file a second name in the mailbox's directory. Message files are never
    /// rewritten, so both names stay correct for as long as each is recorded.
    pub(crate) fn link(&self, file: &str, mailbox: &str) -> Result<String, StoreError> {
        let copy = format!("{mailbox}/{}", random_name()?);
        fs::hard_link(self.path(file), self.path(&copy))?;
        sync_directory(&self.root.join(mailbox))?;
        Ok(copy)
    }

    /// Removes a message file the caller no longer records.
    pub(crate) fn remove(&self, file: &str) -> Result<(), StoreError> {
        match fs::remove_file(self.path(file)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// Removes several files, trying each one; the first failure is returned.
    pub(crate) fn remove_all(&self, files: &[String]) -> Result<(), StoreError> {
        let mut outcome = Ok(());
        for file in files {
            outcome = outcome.and(self.remove(file));
        }
        outcome
    }

    /// Removes a mailbox directory that holds nothing; one with other entries stays.
    pub(crate) fn remove_empty_mailbox(&self, mailbox: &str) -> Result<(), StoreError> {
        use std::io::ErrorKind::{DirectoryNotEmpty, NotFound};
        match fs::remove_dir(self.root.join(mailbox)) {
            Err(error) if !matches!(error.kind(), DirectoryNotEmpty | NotFound) => {
                Err(error.into())
            }
            _ => sync_directory(&self.root),
        }
    }

    /// Sets an unrecorded file aside under its relative name, or under a new name if an earlier
    /// file already has that one. Nothing is deleted or overwritten.
    pub(crate) fn quarantine(&self, file: &str) -> Result<(), StoreError> {
        self.set_aside(&self.path(file), file)
    }

    /// Moves `source` to `relative` in quarantine, or beside it under a new name if taken.
    fn set_aside(&self, source: &Path, relative: &str) -> Result<(), StoreError> {
        let mut target = self.quarantine.join(relative);
        let directory = target.parent().unwrap_or(&self.quarantine).to_path_buf();
        create_private_directory(&directory)?;
        sync_directory(&self.quarantine)?;
        // The store holds the directory lock, so nothing can appear between check and rename.
        if target.symlink_metadata().is_ok() {
            target = directory.join(random_name()?);
        }
        fs::rename(source, &target)?;
        sync_directory(&directory)?;
        sync_directory(source.parent().unwrap_or(&self.root))
    }

    /// The path of a quarantined file; `id` must come from `list_quarantine`.
    pub(crate) fn quarantined_path(&self, id: &str) -> PathBuf {
        self.quarantine.join(id)
    }

    /// Relative names of the files in quarantine, found the same careful way as in `mail/`.
    pub(crate) fn list_quarantine(&self) -> Result<Vec<String>, StoreError> {
        if !self.quarantine.is_dir() {
            return Ok(Vec::new());
        }
        Ok(list_tree(&self.quarantine, &[QUEUE_IN_QUARANTINE])?.files)
    }

    /// Removes a quarantine copy once its mail is stored again.
    pub(crate) fn discard_quarantined(&self, id: &str) -> Result<(), StoreError> {
        let path = self.quarantined_path(id);
        fs::remove_file(&path)?;
        sync_directory(path.parent().unwrap_or(&self.quarantine))
    }

    /// Lists what the store created, without following links.
    pub(crate) fn list(&self) -> Result<Listing, StoreError> {
        list_tree(&self.root, &[])
    }
}

/// What the store created below `root`: `tmp`, mailbox directories and the `extra` ones.
fn list_tree(root: &Path, extra: &[&str]) -> Result<Listing, StoreError> {
    let mut listing = Listing::default();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let known = is_store_directory(&name) || extra.contains(&name.as_str());
        if entry.file_type()?.is_dir() && known {
            list_directory(&entry.path(), &name, &mut listing)?;
        } else {
            listing.unexpected.push(name);
        }
    }
    Ok(listing)
}

/// Files directly in `path`, named `prefix/name` (just `name` with an empty prefix).
fn list_directory(path: &Path, prefix: &str, listing: &mut Listing) -> Result<(), StoreError> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if entry.file_type()?.is_file() && is_message_name(&name) {
            listing.files.push(relative);
        } else {
            listing.unexpected.push(relative);
        }
    }
    Ok(())
}

/// `tmp`, or a mailbox address written in its normal lower-case form.
fn is_store_directory(name: &str) -> bool {
    name == TEMPORARY || Address::parse(name).is_ok_and(|address| address.as_str() == name)
}

fn is_message_name(name: &str) -> bool {
    name.len() == NAME_BYTES * 2 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn create_private_directory(path: &Path) -> Result<(), StoreError> {
    DirBuilder::new()
        .recursive(true)
        .mode(PRIVATE_DIRECTORY)
        .create(path)?;
    Ok(())
}

pub(crate) fn sync_directory(path: &Path) -> Result<(), StoreError> {
    File::open(path)?.sync_all()?;
    Ok(())
}

pub(crate) fn random_name() -> Result<String, StoreError> {
    let mut bytes = [0_u8; NAME_BYTES];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| StoreError::Random)?;
    Ok(hex(&bytes))
}
