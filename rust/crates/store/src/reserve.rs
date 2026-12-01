//! A block of disk the store gives up when the disk is full, so that it can still start and
//! delete mail, which is what frees real space. Deliveries never use it: they are told to
//! retry later.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::StoreError;

/// The size the write-ahead log is allowed to keep (`journal_size_limit`).
const RESERVE_BYTES: u64 = 16 * 1024 * 1024;
const FILE_NAME: &str = "reserve";
const BLOCK: usize = 64 * 1024;

/// Writes the reserve if it is not there. Failing for lack of space is accepted: there is
/// then nothing to set aside.
pub(crate) fn ensure(directory: &Path) -> Result<(), StoreError> {
    let path = directory.join(FILE_NAME);
    if fs::metadata(&path).is_ok_and(|metadata| metadata.len() == RESERVE_BYTES) {
        return Ok(());
    }
    // Written out, not just sized: a sparse file would reserve nothing.
    let written = write_zeros(&path).map_err(StoreError::from);
    match written {
        Err(error) => {
            release(directory);
            if error.is_out_of_space() {
                Ok(())
            } else {
                Err(error)
            }
        }
        Ok(()) => Ok(()),
    }
}

fn write_zeros(path: &Path) -> std::io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    let block = vec![0_u8; BLOCK];
    let mut left = RESERVE_BYTES;
    while left > 0 {
        let length = usize::try_from(left).map_or(BLOCK, |left| left.min(BLOCK));
        file.write_all(block.get(..length).unwrap_or(&block))?;
        left -= u64::try_from(length).unwrap_or(left);
    }
    file.sync_all()
}

/// Gives the space back; false if there was none to give.
pub(crate) fn release(directory: &Path) -> bool {
    fs::remove_file(directory.join(FILE_NAME)).is_ok()
}

/// Runs `operation`, and once more with the reserve released if the disk was full.
pub(crate) fn retrying<T>(
    directory: &Path,
    mut operation: impl FnMut() -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    match operation() {
        Err(error) if error.is_out_of_space() && release(directory) => operation(),
        outcome => outcome,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> StoreError {
        std::io::Error::from(std::io::ErrorKind::StorageFull).into()
    }

    #[test]
    fn the_reserve_is_real_blocks_and_is_written_once() {
        use std::os::unix::fs::MetadataExt;

        let directory = tempfile::tempdir().expect("temporary directory");
        ensure(directory.path()).expect("ensure");
        let path = directory.path().join(FILE_NAME);
        let metadata = fs::metadata(&path).expect("metadata");
        assert_eq!(metadata.len(), RESERVE_BYTES);
        assert_eq!(metadata.mode() & 0o777, 0o600);
        fs::write(&path, b"short").expect("damage");
        ensure(directory.path()).expect("ensure again");
        assert_eq!(fs::metadata(&path).expect("metadata").len(), RESERVE_BYTES);
        assert!(release(directory.path()) && !release(directory.path()));
    }

    #[test]
    fn a_full_disk_releases_the_reserve_and_tries_once_more() {
        let directory = tempfile::tempdir().expect("temporary directory");
        ensure(directory.path()).expect("ensure");
        let mut calls = 0;
        let outcome = retrying(directory.path(), || {
            calls += 1;
            if calls == 1 { Err(full()) } else { Ok(calls) }
        });
        assert_eq!(outcome.expect("second try"), 2);
        assert!(!directory.path().join(FILE_NAME).exists());
    }

    #[test]
    fn without_a_reserve_or_for_other_failures_there_is_no_second_try() {
        let directory = tempfile::tempdir().expect("temporary directory");
        for (reserved, error) in [
            (false, full as fn() -> StoreError),
            (true, || StoreError::NotFound),
        ] {
            if reserved {
                ensure(directory.path()).expect("ensure");
            }
            let mut calls = 0;
            let outcome: Result<(), _> = retrying(directory.path(), || {
                calls += 1;
                Err(error())
            });
            assert!(outcome.is_err() && calls == 1);
        }
        assert!(directory.path().join(FILE_NAME).exists());
    }
}
