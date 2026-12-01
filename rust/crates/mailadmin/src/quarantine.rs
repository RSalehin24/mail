//! `mailadmin quarantine`: look at quarantined files and put them back.
//!
//! The store is locked while the server runs, so this works with the server stopped.

use std::error::Error;
use std::fmt::Write as _;
use std::path::Path;

use mailadmin_core::Address;
use mailadmin_store::{Restored, Store, StoreError};

type Outcome = Result<String, Box<dyn Error>>;

/// Runs `list DATA_DIR` or `restore DATA_DIR ID [MAILBOX]`.
pub fn run(arguments: &[&str]) -> Outcome {
    match arguments {
        ["list", directory] => list(&open(directory)?),
        ["restore", directory, id] => restore(&mut open(directory)?, id, None),
        ["restore", directory, id, mailbox] => {
            let mailbox = Address::parse(mailbox)?;
            restore(&mut open(directory)?, id, Some(&mailbox))
        }
        _ => Err("usage: quarantine list DATA_DIR | restore DATA_DIR ID [MAILBOX]".into()),
    }
}

fn open(directory: &str) -> Result<Store, Box<dyn Error>> {
    let path = Path::new(directory);
    // `Store::open` creates what is missing; a mistyped path must not create an empty store.
    if !path.join("mailadmin.db").is_file() {
        return Err(format!("no mail store in {directory}").into());
    }
    match Store::open(path) {
        Err(StoreError::InUse) => Err("the server is running; stop it first".into()),
        other => Ok(other?),
    }
}

fn list(store: &Store) -> Outcome {
    let entries = store.quarantined()?;
    if entries.is_empty() {
        return Ok("quarantine is empty".to_owned());
    }
    let mut text = String::new();
    for entry in entries {
        let owner = entry.owner.map_or_else(
            || "(unknown, may be incomplete)".to_owned(),
            |a| a.to_string(),
        );
        writeln!(text, "{}  {} bytes  owner: {owner}", entry.id, entry.size)?;
    }
    Ok(text.trim_end().to_owned())
}

fn restore(store: &mut Store, id: &str, mailbox: Option<&Address>) -> Outcome {
    Ok(match store.restore_quarantined(id, mailbox)? {
        Restored::Delivered(uid) => format!("restored to INBOX as UID {}", uid.0),
        Restored::AlreadyPresent => "the mailbox already has this message; copy removed".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_restores_a_file_the_database_does_not_know() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().to_str().expect("utf8");
        let mailbox = Address::parse("mail@rsalehin24.me").expect("address");
        let mut store = Store::open(directory.path()).expect("open");
        store
            .ensure_primary_domain("rsalehin24.me", 1)
            .expect("domain");
        store.create_account(&mailbox, 1).expect("account");
        let folder = directory.path().join("mail").join(mailbox.as_str());
        std::fs::create_dir_all(&folder).expect("mailbox directory");
        std::fs::write(folder.join("a".repeat(32)), b"Subject: lost\r\n\r\n").expect("write");
        store.repair().expect("repair");
        assert!(
            run(&["list", path])
                .expect_err("locked")
                .to_string()
                .contains("running")
        );
        drop(store);

        let id = format!("{mailbox}/{}", "a".repeat(32));
        let listed = run(&["list", path]).expect("list");
        assert!(
            listed.contains(&id) && listed.contains("owner: mail@rsalehin24.me"),
            "{listed}"
        );
        assert_eq!(
            run(&["restore", path, &id]).expect("restore"),
            "restored to INBOX as UID 1"
        );
        assert_eq!(run(&["list", path]).expect("list"), "quarantine is empty");
    }

    #[test]
    fn wrong_usage_and_missing_stores_are_errors_that_create_nothing() {
        assert!(run(&["nonsense"]).is_err());
        let missing = std::env::temp_dir().join(format!("mailadmin-none-{}", std::process::id()));
        let missing_text = missing.to_str().expect("utf8");
        assert!(run(&["list", missing_text]).is_err());
        assert!(!missing.exists());
    }
}
