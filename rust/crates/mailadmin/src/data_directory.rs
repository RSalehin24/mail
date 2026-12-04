//! Opening the data directory for a command-line task.

use std::error::Error;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use mailadmin_store::{Store, StoreError};

/// Opens the store in an existing directory. A command run as another user (say with `sudo`)
/// would leave files the server cannot read, so only the directory's owner may do this.
/// Opens a store that must exist already: `Store::open` creates what is missing, and a
/// mistyped path must not create an empty store.
pub fn open_existing(directory: &str) -> Result<Store, Box<dyn Error>> {
    if !Path::new(directory).join("mailadmin.db").is_file() {
        return Err(format!("no mail store in {directory}").into());
    }
    open(directory)
}

pub fn open(directory: &str) -> Result<Store, Box<dyn Error>> {
    let path = Path::new(directory);
    require_owner(path)?;
    match Store::open(path) {
        Err(StoreError::InUse) => Err("the server is running; stop it first".into()),
        other => Ok(other?),
    }
}

/// Refuses a directory that is missing or belongs to another user than this process's
/// effective user, whose files the server could not read.
pub fn require_owner(directory: &Path) -> Result<(), Box<dyn Error>> {
    let owner = std::fs::metadata(directory)
        .map_err(|error| format!("cannot use {}: {error}", directory.display()))?
        .uid();
    // `/proc/self` belongs to the effective user of this process.
    require_same_user(owner, std::fs::metadata("/proc/self")?.uid())?;
    Ok(())
}

fn require_same_user(owner: u32, user: u32) -> Result<(), String> {
    if owner == user {
        Ok(())
    } else {
        Err(format!(
            "the data directory belongs to user {owner}, not {user}; run this as that user"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_owner_of_the_directory_is_accepted() {
        assert_eq!(require_same_user(990, 990), Ok(()));
        let refused = require_same_user(990, 0).expect_err("another user");
        assert!(refused.contains("run this as that user"), "{refused}");
    }

    #[test]
    fn a_directory_of_this_user_opens_and_a_missing_one_is_not_created() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().to_str().expect("utf8");
        assert!(open(path).is_ok());
        let missing = format!("{path}/missing");
        assert!(open(&missing).is_err());
        assert!(!Path::new(&missing).exists());
    }
}
