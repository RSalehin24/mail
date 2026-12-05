//! The webmail's index (R9 10.4, 11-PRODUCT 4a): who a message is from and to, its subject,
//! date, snippet, attachments and conversation, and the words search finds it by, read once
//! from the message file and kept in the store. Messages are indexed when a list asks for
//! them and in the background; delivery is left untouched.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use mail_parser::{Message, MessageParser};
use mailadmin_store::{IndexEntry, SearchText, Store, StoreError};

const SNIPPET_CHARACTERS: usize = 160;
/// The body text kept for search; a longer body is searched by its start.
const SEARCH_CHARACTERS: usize = 64 * 1024;
/// Messages indexed per round, so the store is never held long.
const ROUND: i64 = 64;
const PAUSE: Duration = Duration::from_secs(10);

/// What the list and search know about the message in `bytes`, which arrived at `arrived`.
#[must_use]
pub fn index_message(bytes: &[u8], arrived: i64) -> (IndexEntry, SearchText) {
    let Some(message) = MessageParser::new().parse(bytes) else {
        let entry = IndexEntry {
            date: arrived,
            thread: String::new(),
            ..IndexEntry::default()
        };
        return (entry, SearchText::default());
    };
    let (from_name, from_address) = message
        .from()
        .and_then(|list| list.first())
        .map(|mailbox| {
            (
                mailbox.name().unwrap_or_default().to_owned(),
                mailbox.address().unwrap_or_default().to_owned(),
            )
        })
        .unwrap_or_default();
    let recipients = recipients(&message);
    let subject = message.subject().unwrap_or_default().trim().to_owned();
    let body: String = message
        .text_bodies()
        .collect::<Vec<_>>()
        .join("\n")
        .chars()
        .take(SEARCH_CHARACTERS)
        .collect();
    let snippet = message
        .body_preview(SNIPPET_CHARACTERS)
        .map(|preview| preview.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let people = format!("{from_name} {from_address} {recipients}");
    let entry = IndexEntry {
        from_name,
        from_address,
        recipients,
        subject: subject.clone(),
        date: message.date().map_or(arrived, |date| date.to_timestamp()),
        snippet,
        attachments: message.has_attachments(),
        thread: thread(&message),
    };
    (
        entry,
        SearchText {
            subject,
            people,
            body,
        },
    )
}

/// The `To` and `Cc` addresses, comma-separated.
fn recipients(message: &Message<'_>) -> String {
    [message.to(), message.cc()]
        .into_iter()
        .flatten()
        .flat_map(|list| {
            list.mailboxes()
                .filter_map(|mailbox| mailbox.address().map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The conversation: the first message it refers to, else its own Message-ID.
fn thread(message: &Message<'_>) -> String {
    message
        .references()
        .and_then(|list| list.first())
        .or_else(|| message.in_reply_to().and_then(|list| list.first()))
        .or_else(|| message.message_id())
        .unwrap_or_default()
        .to_owned()
}

/// Why a round of indexing stopped.
#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// Another thread panicked while holding the store.
    #[error("the store lock is poisoned")]
    Lock,
}

/// Indexes up to `limit` messages that have no index yet; the store is held only to read
/// each file and to save each result. Returns how many were indexed.
pub fn index_pending(store: &Mutex<Store>, limit: i64) -> Result<usize, IndexError> {
    let lock = || store.lock().map_err(|_| IndexError::Lock);
    let waiting = lock()?.unindexed(limit)?;
    let mut indexed = 0;
    for (id, folder, uid) in waiting {
        let read = {
            let store = lock()?;
            let arrived = store
                .message(folder, uid)?
                .map(|message| message.internal_date);
            arrived.map(|arrived| store.read(folder, uid).map(|bytes| (bytes, arrived)))
        };
        // Gone in the meantime, or unreadable: an unreadable file is indexed empty so it is
        // not read again on every round.
        let (entry, search) = match read {
            None => continue,
            Some(Ok((bytes, arrived))) => index_message(&bytes, arrived),
            Some(Err(_)) => (IndexEntry::default(), SearchText::default()),
        };
        let mut store = lock()?;
        store.save_index(id, (&entry, &search))?;
        // Labels that take this sender's mail (once, now that the sender is known).
        store.apply_label_senders(id)?;
        drop(store);
        indexed += 1;
    }
    Ok(indexed)
}

/// Indexes new messages every few seconds until `shutdown` completes.
pub async fn run_indexer(
    store: Arc<Mutex<Store>>,
    shutdown: impl std::future::Future<Output = ()>,
) {
    tokio::pin!(shutdown);
    loop {
        let worker = Arc::clone(&store);
        match tokio::task::spawn_blocking(move || index_pending(&worker, ROUND)).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => tracing::warn!(component = "webmail", %error, "indexing failed"),
            Err(error) => tracing::warn!(component = "webmail", %error, "indexing stopped"),
        }
        tokio::select! {
            () = &mut shutdown => return,
            () = tokio::time::sleep(PAUSE) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MESSAGE: &str = "From: \"Ada Lovelace\" <ada@example.org>\r\n\
        To: team@rsalehin24.me\r\nCc: Bob <bob@example.org>\r\n\
        Subject: Quarterly   numbers\r\nDate: Thu, 03 Dec 2026 10:00:00 +0000\r\n\
        Message-ID: <three@example.org>\r\nReferences: <one@example.org> <two@example.org>\r\n\
        MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
        --b\r\nContent-Type: text/plain\r\n\r\nHello   team,\r\nthe numbers   are in.\r\n\
        --b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=q.pdf\r\n\r\nPDF\r\n--b--\r\n";

    #[test]
    fn a_message_gives_its_people_subject_date_thread_and_snippet() {
        let (entry, search) = index_message(MESSAGE.as_bytes(), 1);
        assert_eq!(
            (entry.from_name.as_str(), entry.from_address.as_str()),
            ("Ada Lovelace", "ada@example.org")
        );
        assert_eq!(entry.recipients, "team@rsalehin24.me, bob@example.org");
        assert_eq!(entry.subject, "Quarterly   numbers");
        assert_eq!(entry.date, 1_796_292_000);
        assert_eq!(
            entry.thread, "one@example.org",
            "the conversation starts at the first reference"
        );
        assert!(entry.attachments);
        assert!(
            entry.snippet.starts_with("Hello team, the numbers are in."),
            "{}",
            entry.snippet
        );
        assert!(search.people.contains("bob@example.org") && search.body.contains("numbers"));
    }

    #[test]
    fn unreadable_bytes_keep_the_arrival_time() {
        let (entry, _) = index_message(b"", 42);
        assert_eq!(entry.date, 42);
    }

    #[test]
    fn a_round_indexes_waiting_messages_and_search_finds_them() {
        let directory = tempfile::tempdir().expect("directory");
        let mut store = Store::open(directory.path()).expect("store");
        store
            .ensure_primary_domain("rsalehin24.me", 1)
            .expect("domain");
        let address = mailadmin_core::Address::parse("team@rsalehin24.me").expect("address");
        let account = store.create_account(&address, 1).expect("account");
        let inbox = store
            .folders(account)
            .expect("folders")
            .first()
            .expect("inbox")
            .id;
        let message = mailadmin_store::NewMessage {
            bytes: MESSAGE.as_bytes(),
            internal_date: 5,
            flags: mailadmin_store::Flags::default(),
        };
        store.deliver(inbox, message).expect("deliver");
        let store = Mutex::new(store);
        assert_eq!(index_pending(&store, 10).expect("round"), 1);
        assert_eq!(
            index_pending(&store, 10).expect("again"),
            0,
            "nothing left to index"
        );
        let store = store.lock().expect("store");
        assert_eq!(
            store
                .search_page(account, "quarterly", (0, 10))
                .expect("search")
                .total,
            1
        );
    }
}
