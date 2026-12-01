//! What a mail client does to a mailbox: keywords, subscriptions, copy, move and expunge.
//!
//! Copy, move and expunge take whole sets and happen completely or not at all. A copy is a
//! second name for the same immutable file, so it costs no disk space.

use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use crate::messages::next_uid;
use crate::{Flags, FolderId, Store, StoreError, Uid, reserve};

/// What a copy needs to know about its source.
struct Source {
    id: i64,
    file: String,
}

impl Store {
    /// Whether a folder appears in the client's subscription list.
    pub fn set_subscribed(&mut self, folder: FolderId, subscribed: bool) -> Result<(), StoreError> {
        let changed = self.connection.execute(
            "UPDATE folders SET subscribed = ?1 WHERE id = ?2",
            params![subscribed, folder.0],
        )?;
        require_change(changed)
    }

    /// Replaces the user keywords of a message.
    pub fn set_keywords(
        &mut self,
        folder: FolderId,
        uid: Uid,
        keywords: &[String],
    ) -> Result<(), StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = message_id(&transaction, folder, uid)?;
        transaction.execute("DELETE FROM keywords WHERE message_id = ?1", [id])?;
        for keyword in keywords {
            transaction.execute(
                "INSERT OR IGNORE INTO keywords (message_id, keyword) VALUES (?1, ?2)",
                params![id, keyword],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Copies messages into another folder of the same account, with their flags, keywords and
    /// dates. Returns the new UIDs in the order given.
    pub fn copy_messages(
        &mut self,
        from: FolderId,
        uids: &[Uid],
        to: FolderId,
    ) -> Result<Vec<Uid>, StoreError> {
        let mailbox = self.same_mailbox(from, to)?;
        let mut copies = Vec::with_capacity(uids.len());
        let outcome = self
            .link_all((from, uids), &mailbox, &mut copies)
            .and_then(|()| self.record_copies(&copies, to));
        if outcome.is_err() {
            for (_, file) in &copies {
                self.discard(file);
            }
        }
        outcome
    }

    /// Moves messages into another folder of the same account. Returns the new UIDs in the
    /// order given.
    pub fn move_messages(
        &mut self,
        from: FolderId,
        uids: &[Uid],
        to: FolderId,
    ) -> Result<Vec<Uid>, StoreError> {
        self.same_mailbox(from, to)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut moved = Vec::with_capacity(uids.len());
        for uid in uids {
            let id = message_id(&transaction, from, *uid)?;
            let new = next_uid(&transaction, to)?;
            transaction.execute(
                "UPDATE messages SET folder_id = ?1, uid = ?2 WHERE id = ?3",
                params![to.0, new.0, id],
            )?;
            moved.push(new);
        }
        transaction.commit()?;
        Ok(moved)
    }

    /// Removes the messages flagged `\Deleted`, only those in `only` if given. Returns their
    /// UIDs in ascending order.
    pub fn expunge(
        &mut self,
        folder: FolderId,
        only: Option<&[Uid]>,
    ) -> Result<Vec<Uid>, StoreError> {
        let removed = reserve::retrying(&self.directory, || {
            delete_flagged(&mut self.connection, folder, only)
        })?;
        // Rows first: a crash here leaves unrecorded files, which repair sets aside.
        let files: Vec<String> = removed.iter().map(|(_, file)| file.clone()).collect();
        self.files.remove_all(&files)?;
        Ok(removed.into_iter().map(|(uid, _)| uid).collect())
    }

    fn same_mailbox(&self, from: FolderId, to: FolderId) -> Result<String, StoreError> {
        let mailbox = self.mailbox_of(from)?;
        if self.mailbox_of(to)? == mailbox {
            Ok(mailbox)
        } else {
            Err(StoreError::NotFound)
        }
    }

    /// Gives every source file a second name, noting each as soon as it exists.
    fn link_all(
        &mut self,
        (from, uids): (FolderId, &[Uid]),
        mailbox: &str,
        copies: &mut Vec<(i64, String)>,
    ) -> Result<(), StoreError> {
        for uid in uids {
            let source = self.source(from, *uid)?;
            copies.push((source.id, self.files.link(&source.file, mailbox)?));
        }
        Ok(())
    }

    fn source(&self, folder: FolderId, uid: Uid) -> Result<Source, StoreError> {
        self.connection
            .query_row(
                "SELECT id, file FROM messages WHERE folder_id = ?1 AND uid = ?2",
                params![folder.0, uid.0],
                |row| {
                    Ok(Source {
                        id: row.get(0)?,
                        file: row.get(1)?,
                    })
                },
            )
            .optional()?
            .ok_or(StoreError::NotFound)
    }

    fn record_copies(
        &mut self,
        copies: &[(i64, String)],
        to: FolderId,
    ) -> Result<Vec<Uid>, StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut uids = Vec::with_capacity(copies.len());
        for (source, file) in copies {
            let uid = next_uid(&transaction, to)?;
            transaction.execute(
                "INSERT INTO messages (folder_id, uid, file, size, internal_date, flags, sha256)
                 SELECT ?1, ?2, ?3, size, internal_date, flags, sha256 FROM messages
                 WHERE id = ?4",
                params![to.0, uid.0, file, source],
            )?;
            let copy = transaction.last_insert_rowid();
            transaction.execute(
                "INSERT INTO keywords (message_id, keyword)
                 SELECT ?1, keyword FROM keywords WHERE message_id = ?2",
                params![copy, source],
            )?;
            uids.push(uid);
        }
        transaction.commit()?;
        Ok(uids)
    }
}

fn require_change(changed: usize) -> Result<(), StoreError> {
    if changed == 0 {
        Err(StoreError::NotFound)
    } else {
        Ok(())
    }
}

fn message_id(
    transaction: &Transaction<'_>,
    folder: FolderId,
    uid: Uid,
) -> Result<i64, StoreError> {
    transaction
        .query_row(
            "SELECT id FROM messages WHERE folder_id = ?1 AND uid = ?2",
            params![folder.0, uid.0],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(StoreError::NotFound)
}

fn delete_flagged(
    connection: &mut rusqlite::Connection,
    folder: FolderId,
    only: Option<&[Uid]>,
) -> Result<Vec<(Uid, String)>, StoreError> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut flagged = transaction
        .prepare(
            "SELECT uid, file FROM messages
             WHERE folder_id = ?1 AND flags & ?2 != 0 ORDER BY uid",
        )?
        .query_map(params![folder.0, Flags::DELETED.0], |row| {
            Ok((Uid(row.get(0)?), row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(only) = only {
        let only: std::collections::HashSet<u32> = only.iter().map(|uid| uid.0).collect();
        flagged.retain(|(uid, _)| only.contains(&uid.0));
    }
    for (uid, _) in &flagged {
        transaction.execute(
            "DELETE FROM messages WHERE folder_id = ?1 AND uid = ?2",
            params![folder.0, uid.0],
        )?;
    }
    transaction.commit()?;
    Ok(flagged)
}

#[cfg(test)]
mod tests {
    use crate::tests::{Fixture, NOW, address, files_below, fixture, message};
    use crate::{Flags, FolderId, StoreError, Uid};

    fn folder(fixture: &Fixture, name: &str) -> FolderId {
        let account = fixture
            .store
            .find_account(&address("mail@rsalehin24.me"))
            .expect("query")
            .expect("account");
        let found = fixture.store.folder_id(account, name).expect("query");
        found.expect("folder")
    }

    /// Delivers `count` messages whose bodies are their own UID.
    fn filled(count: u32) -> (Fixture, FolderId) {
        let mut fixture = fixture();
        let inbox = fixture.inbox;
        for number in 1..=count {
            fixture
                .store
                .deliver(inbox, message(number.to_string().as_bytes()))
                .expect("deliver");
        }
        let archive = folder(&fixture, "Archive");
        (fixture, archive)
    }

    fn contents(fixture: &Fixture, folder: FolderId) -> Vec<(u32, String)> {
        let messages = fixture.store.messages(folder).expect("list");
        messages
            .iter()
            .map(|entry| {
                let bytes = fixture.store.read(folder, entry.uid).expect("read");
                (entry.uid.0, String::from_utf8(bytes).expect("text"))
            })
            .collect()
    }

    fn pairs(entries: &[(u32, &str)]) -> Vec<(u32, String)> {
        entries
            .iter()
            .map(|(uid, text)| (*uid, (*text).to_owned()))
            .collect()
    }

    #[test]
    fn keywords_are_replaced_and_listed() {
        let (mut fixture, _) = filled(1);
        let inbox = fixture.inbox;
        let set = |fixture: &mut Fixture, words: &[&str]| {
            let words: Vec<String> = words.iter().map(|&word| word.to_owned()).collect();
            fixture
                .store
                .set_keywords(inbox, Uid(1), &words)
                .expect("set");
            fixture.store.messages(inbox).expect("list")
        };
        let listed = set(&mut fixture, &["$Forwarded", "later", "later"]);
        assert_eq!(
            listed.first().expect("message").keywords,
            ["$Forwarded", "later"]
        );
        let listed = set(&mut fixture, &[]);
        assert!(listed.first().expect("message").keywords.is_empty());
        assert!(matches!(
            fixture.store.set_keywords(inbox, Uid(9), &[]),
            Err(StoreError::NotFound)
        ));
    }

    #[test]
    fn a_copy_keeps_everything_and_survives_removing_the_original() {
        let (mut fixture, archive) = filled(3);
        let inbox = fixture.inbox;
        fixture
            .store
            .set_flags(inbox, Uid(3), Flags::SEEN)
            .expect("flags");
        fixture
            .store
            .set_keywords(inbox, Uid(3), &["tag".to_owned()])
            .expect("keywords");

        let copied = fixture
            .store
            .copy_messages(inbox, &[Uid(3), Uid(1)], archive)
            .expect("copy");

        assert_eq!(copied, [Uid(1), Uid(2)]);
        assert_eq!(contents(&fixture, archive), pairs(&[(1, "3"), (2, "1")]));
        let first = fixture.store.messages(archive).expect("list").remove(0);
        assert_eq!((first.flags, first.internal_date), (Flags::SEEN, NOW));
        assert_eq!(first.keywords, ["tag"]);

        fixture.store.remove(inbox, Uid(3)).expect("remove");
        assert_eq!(contents(&fixture, archive), pairs(&[(1, "3"), (2, "1")]));
        let report = fixture.store.repair().expect("repair");
        assert_eq!(report.quarantined_files, 0);
    }

    #[test]
    fn a_copy_or_move_of_a_missing_message_changes_nothing() {
        let (mut fixture, archive) = filled(2);
        let inbox = fixture.inbox;
        let mail = fixture.directory.path().join("mail");
        for outcome in [
            fixture
                .store
                .copy_messages(inbox, &[Uid(1), Uid(9)], archive),
            fixture
                .store
                .move_messages(inbox, &[Uid(1), Uid(9)], archive),
        ] {
            assert!(matches!(outcome, Err(StoreError::NotFound)));
        }
        assert!(contents(&fixture, archive).is_empty());
        assert_eq!(contents(&fixture, inbox), pairs(&[(1, "1"), (2, "2")]));
        assert_eq!(files_below(&mail), 2);
    }

    #[test]
    fn messages_do_not_cross_accounts() {
        let (mut fixture, _) = filled(1);
        let other = fixture
            .store
            .create_account(&address("other@rsalehin24.me"), NOW)
            .expect("account");
        let theirs = fixture.store.folder_id(other, "INBOX").expect("query");
        let theirs = theirs.expect("inbox");
        let inbox = fixture.inbox;
        assert!(
            fixture
                .store
                .copy_messages(inbox, &[Uid(1)], theirs)
                .is_err()
        );
        assert!(
            fixture
                .store
                .move_messages(inbox, &[Uid(1)], theirs)
                .is_err()
        );
        assert!(contents(&fixture, theirs).is_empty());
    }

    #[test]
    fn a_move_gives_new_uids_and_never_reuses_old_ones() {
        let (mut fixture, archive) = filled(3);
        let inbox = fixture.inbox;
        let moved = fixture
            .store
            .move_messages(inbox, &[Uid(2)], archive)
            .expect("move");
        assert_eq!(moved, [Uid(1)]);
        assert_eq!(contents(&fixture, inbox), pairs(&[(1, "1"), (3, "3")]));
        assert_eq!(contents(&fixture, archive), pairs(&[(1, "2")]));
        let back = fixture
            .store
            .move_messages(archive, &[Uid(1)], inbox)
            .expect("back");
        assert_eq!(back, [Uid(4)]);
    }

    #[test]
    fn expunge_removes_only_deleted_messages_and_their_files() {
        let (mut fixture, _) = filled(4);
        let inbox = fixture.inbox;
        for uid in [Uid(1), Uid(3), Uid(4)] {
            fixture
                .store
                .set_flags(inbox, uid, Flags::DELETED)
                .expect("flags");
        }
        let removed = fixture
            .store
            .expunge(inbox, Some(&[Uid(2), Uid(3)]))
            .expect("expunge");
        assert_eq!(removed, [Uid(3)]);
        let removed = fixture.store.expunge(inbox, None).expect("expunge");
        assert_eq!(removed, [Uid(1), Uid(4)]);
        assert_eq!(contents(&fixture, inbox), pairs(&[(2, "2")]));
        assert_eq!(files_below(&fixture.directory.path().join("mail")), 1);
    }

    #[test]
    fn subscriptions_are_remembered() {
        let (mut fixture, archive) = filled(0);
        let subscribed = |fixture: &Fixture| {
            let account = fixture
                .store
                .find_account(&address("mail@rsalehin24.me"))
                .expect("query")
                .expect("account");
            let folders = fixture.store.folders(account).expect("folders");
            folders.iter().filter(|folder| folder.subscribed).count()
        };
        assert_eq!(subscribed(&fixture), 6);
        fixture
            .store
            .set_subscribed(archive, false)
            .expect("unsubscribe");
        assert_eq!(subscribed(&fixture), 5);
    }
}
