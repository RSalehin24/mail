//! Holding a message while it arrives: small ones in memory, large ones in a file.
//!
//! The file is removed from its directory as soon as it is created and lives only as long as
//! the handle, so a crash leaves nothing behind. Nothing here is accepted mail yet.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Largest message kept in memory while it arrives (03-PROTOCOLS section 8).
pub(crate) const IN_MEMORY: usize = 1024 * 1024;

static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

/// The directory spool files are created in.
#[derive(Debug, Clone)]
pub(crate) struct SpoolDirectory(PathBuf);

impl SpoolDirectory {
    pub(crate) fn create(path: &Path) -> io::Result<Self> {
        DirBuilder::new().recursive(true).mode(0o700).create(path)?;
        Ok(Self(path.to_path_buf()))
    }

    fn unlinked_file(&self) -> io::Result<File> {
        let number = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
        let path = self.0.join(format!("{}-{number}", std::process::id()));
        // Only a crash between these two calls can leave a file; replace it next time.
        let _ = fs::remove_file(&path);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        fs::remove_file(&path)?;
        Ok(file)
    }
}

#[derive(Debug)]
pub(crate) struct Spool {
    directory: SpoolDirectory,
    memory: Vec<u8>,
    file: Option<File>,
    length: usize,
}

impl Spool {
    pub(crate) fn new(directory: SpoolDirectory) -> Self {
        Self {
            directory,
            memory: Vec::new(),
            file: None,
            length: 0,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.length
    }

    pub(crate) fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.length = self.length.saturating_add(data.len());
        if self.file.is_none() && self.length > IN_MEMORY {
            let mut file = self.directory.unlinked_file()?;
            file.write_all(&self.memory)?;
            self.memory = Vec::new();
            self.file = Some(file);
        }
        match &mut self.file {
            Some(file) => file.write_all(data),
            None => {
                self.memory.extend_from_slice(data);
                Ok(())
            }
        }
    }

    /// Everything written, in memory.
    pub(crate) fn into_bytes(self) -> io::Result<Vec<u8>> {
        let Some(mut file) = self.file else {
            return Ok(self.memory);
        };
        let mut bytes = Vec::with_capacity(self.length);
        file.seek(SeekFrom::Start(0))?;
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_and_large_messages_come_back_unchanged_and_leave_no_file() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let spool_directory = SpoolDirectory::create(&directory.path().join("spool")).expect("dir");
        for pieces in [1, 3, 300] {
            let mut spool = Spool::new(spool_directory.clone());
            let mut expected = Vec::new();
            for piece in 0..pieces {
                let data = vec![u8::try_from(piece % 251).expect("byte"); 8 * 1024];
                spool.write(&data).expect("write");
                expected.extend_from_slice(&data);
            }
            assert_eq!(spool.len(), expected.len());
            assert_eq!(spool.into_bytes().expect("read"), expected);
            let left = fs::read_dir(directory.path().join("spool")).expect("list");
            assert_eq!(left.count(), 0);
        }
    }

    #[test]
    fn a_large_message_that_cannot_be_spooled_is_an_error() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("spool");
        let mut spool = Spool::new(SpoolDirectory::create(&path).expect("dir"));
        fs::remove_dir(&path).expect("remove");
        spool.write(&vec![0; IN_MEMORY]).expect("in memory");
        assert!(spool.write(b"more").is_err());
    }
}
