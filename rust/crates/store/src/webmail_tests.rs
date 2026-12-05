//! Webmail storage (R9 10.4): the index and search, pages, counts, labels and sessions.

use crate::tests::{NOW, address, fixture};
use crate::{AccountId, Flags, IndexEntry, NewMessage, SearchText, StoreError, WebmailSession};

fn deliver(fixture: &mut crate::tests::Fixture, date: i64, flags: Flags) -> i64 {
    let bytes = format!("Subject: message {date}\r\n\r\nbody {date}\r\n");
    let uid = fixture
        .store
        .deliver(
            fixture.inbox,
            NewMessage {
                bytes: bytes.as_bytes(),
                internal_date: date,
                flags,
            },
        )
        .expect("deliver");
    fixture
        .store
        .message_id(fixture.inbox, uid)
        .expect("read")
        .expect("message")
}

fn entry(subject: &str) -> (IndexEntry, SearchText) {
    (
        IndexEntry {
            subject: subject.to_owned(),
            from_address: "sender@example.org".to_owned(),
            ..IndexEntry::default()
        },
        SearchText {
            subject: subject.to_owned(),
            people: "sender@example.org".to_owned(),
            body: format!("{subject} body"),
        },
    )
}

fn account(fixture: &crate::tests::Fixture) -> AccountId {
    fixture
        .store
        .find_account(&address("mail@rsalehin24.me"))
        .expect("read")
        .expect("account")
}

#[test]
fn unindexed_messages_are_listed_until_indexed_and_search_finds_words() {
    let mut fixture = fixture();
    let first = deliver(&mut fixture, NOW, Flags::default());
    let second = deliver(&mut fixture, NOW + 1, Flags::SEEN);
    let waiting: Vec<i64> = fixture
        .store
        .unindexed(10)
        .expect("unindexed")
        .into_iter()
        .map(|(id, _, _)| id)
        .collect();
    assert_eq!(waiting, [second, first]);
    let (index, search) = entry("Quarterly invoice");
    fixture
        .store
        .save_index(first, (&index, &search))
        .expect("index");
    let (index, search) = entry("Lunch plans");
    fixture
        .store
        .save_index(second, (&index, &search))
        .expect("index");
    assert!(fixture.store.unindexed(10).expect("unindexed").is_empty());

    let account = account(&fixture);
    let found = fixture
        .store
        .search_page(account, "invoice", (0, 10))
        .expect("search");
    assert_eq!(
        (found.total, found.items.first().map(|item| item.id)),
        (1, Some(first))
    );
    // Search words are never read as FTS syntax.
    for odd in ["\"", "invoice OR", "NEAR(a b)", "*", "subject:x"] {
        fixture
            .store
            .search_page(account, odd, (0, 10))
            .expect("no syntax error");
    }
    assert_eq!(
        fixture
            .store
            .search_page(account, "   ", (0, 10))
            .expect("empty")
            .total,
        0
    );

    let page = fixture
        .store
        .folder_page(fixture.inbox, (0, 1))
        .expect("page");
    assert_eq!(page.total, 2);
    assert_eq!(
        page.items
            .first()
            .and_then(|item| item.index.as_ref())
            .map(|index| index.subject.as_str()),
        Some("Lunch plans")
    );
    let counts = fixture.store.folder_counts(account).expect("counts");
    let inbox = counts
        .iter()
        .find(|counts| counts.folder == fixture.inbox)
        .expect("inbox");
    assert_eq!((inbox.unread, inbox.total), (1, 2));

    // Removing a message removes its index and search rows.
    let uid = fixture
        .store
        .message_place(first)
        .expect("place")
        .expect("found")
        .2;
    fixture.store.remove(fixture.inbox, uid).expect("remove");
    assert_eq!(
        fixture
            .store
            .search_page(account, "invoice", (0, 10))
            .expect("search")
            .total,
        0
    );
}

#[test]
fn labels_belong_to_one_account_and_list_their_messages() {
    let mut fixture = fixture();
    let account = account(&fixture);
    let message = deliver(&mut fixture, NOW, Flags::default());
    let work = fixture.store.create_label(account, "Work").expect("label");
    assert!(matches!(
        fixture.store.create_label(account, "Work"),
        Err(StoreError::LabelExists)
    ));
    fixture
        .store
        .set_label((account, work), message, true)
        .expect("on");
    assert_eq!(
        fixture.store.message_labels(message).expect("labels"),
        [work]
    );
    assert_eq!(
        fixture
            .store
            .label_page((account, work), (0, 10))
            .expect("page")
            .total,
        1
    );
    // Another account's label or message is refused.
    let other = AccountId(account.0 + 100);
    assert!(matches!(
        fixture.store.set_label((other, work), message, true),
        Err(StoreError::NotFound)
    ));
    fixture
        .store
        .change_label((account, work), Some("Clients"))
        .expect("rename");
    assert_eq!(
        fixture.store.labels(account).expect("labels"),
        [(work, "Clients".to_owned())]
    );
    fixture
        .store
        .change_label((account, work), None)
        .expect("delete");
    assert!(
        fixture
            .store
            .message_labels(message)
            .expect("labels")
            .is_empty()
    );
    assert!(matches!(
        fixture.store.change_label((account, work), None),
        Err(StoreError::NotFound)
    ));
}

#[test]
fn sessions_are_kept_touched_and_ended() {
    let mut fixture = fixture();
    let account = account(&fixture);
    let session = WebmailSession {
        account,
        last_activity: NOW,
        absolute_expiry: NOW + 3600,
    };
    fixture
        .store
        .create_webmail_session("hash", &session, NOW)
        .expect("create");
    fixture
        .store
        .touch_webmail_session("hash", NOW + 5)
        .expect("touch");
    assert_eq!(
        fixture
            .store
            .webmail_session("hash")
            .expect("read")
            .map(|session| session.last_activity),
        Some(NOW + 5)
    );
    fixture.store.end_webmail_session("hash").expect("end");
    assert_eq!(fixture.store.webmail_session("hash").expect("read"), None);
}

#[test]
fn stale_sessions_are_cleared_and_live_ones_kept() {
    let mut fixture = fixture();
    let account = account(&fixture);
    for (hash, last_activity, absolute_expiry) in [
        ("idle", NOW - 100, NOW + 100),
        ("old", NOW, NOW),
        ("live", NOW, NOW + 100),
    ] {
        let session = WebmailSession {
            account,
            last_activity,
            absolute_expiry,
        };
        fixture
            .store
            .create_webmail_session(hash, &session, NOW)
            .expect("create");
    }
    fixture
        .store
        .end_stale_webmail_sessions(NOW, NOW - 50)
        .expect("clear");
    for (hash, kept) in [("idle", false), ("old", false), ("live", true)] {
        let found = fixture.store.webmail_session(hash).expect("read");
        assert_eq!(found.is_some(), kept, "{hash}");
    }
}

#[test]
fn a_new_password_ends_the_accounts_sessions_and_the_address_is_known() {
    let mut fixture = fixture();
    let account = account(&fixture);
    let session = WebmailSession {
        account,
        last_activity: NOW,
        absolute_expiry: NOW + 3600,
    };
    fixture
        .store
        .create_webmail_session("hash", &session, NOW)
        .expect("create");
    assert_eq!(
        fixture
            .store
            .account_address(account)
            .expect("read")
            .as_deref(),
        Some("mail@rsalehin24.me")
    );
    assert_eq!(
        fixture.store.account_address(AccountId(-1)).expect("read"),
        None
    );
    fixture
        .store
        .set_password_hash(&address("mail@rsalehin24.me"), "new-hash", NOW + 1)
        .expect("password");
    assert_eq!(fixture.store.webmail_session("hash").expect("read"), None);
    assert!(matches!(
        fixture
            .store
            .set_password_hash(&address("nobody@rsalehin24.me"), "hash", NOW),
        Err(StoreError::NotFound)
    ));
}

#[test]
fn a_label_is_a_keyword_and_moves_with_its_message() {
    let mut fixture = fixture();
    let account = account(&fixture);
    let message = deliver(&mut fixture, NOW, Flags::default());
    let label = fixture
        .store
        .create_label(account, "Clients")
        .expect("label");
    fixture
        .store
        .set_label((account, label), message, true)
        .expect("on");
    let archive = fixture
        .store
        .create_folder(account, "Archive-2026", NOW)
        .expect("folder");
    let (_, inbox, uid) = fixture
        .store
        .message_place(message)
        .expect("place")
        .expect("found");
    let moved = fixture
        .store
        .move_messages(inbox, &[uid], archive)
        .expect("move");
    let moved_id = fixture
        .store
        .message_id(archive, *moved.first().expect("uid"))
        .expect("read")
        .expect("moved");
    assert_eq!(
        fixture.store.message_labels(moved_id).expect("labels"),
        [label]
    );
    assert_eq!(
        fixture
            .store
            .label_page((account, label), (0, 10))
            .expect("page")
            .total,
        1
    );
}

#[test]
fn uploads_belong_to_one_account_and_are_cleared() {
    let mut fixture = fixture();
    let account = account(&fixture);
    let other = fixture
        .store
        .create_account(&address("other@rsalehin24.me"), NOW)
        .expect("account");
    let upload = crate::Upload {
        name: "notes.txt".to_owned(),
        content_type: "text/plain".to_owned(),
        bytes: b"hello".to_vec(),
    };
    let first = fixture
        .store
        .save_upload(account, &upload, NOW)
        .expect("save");
    let second = fixture
        .store
        .save_upload(account, &upload, NOW + 10)
        .expect("save");
    assert_eq!(fixture.store.upload(account, first).expect("read"), upload);
    assert!(matches!(
        fixture.store.upload(other, first),
        Err(StoreError::NotFound)
    ));
    assert_eq!(fixture.store.uploaded_bytes(account).expect("sum"), 10);
    assert_eq!(fixture.store.uploaded_bytes(other).expect("sum"), 0);

    fixture
        .store
        .remove_uploads(other, &[first])
        .expect("remove");
    assert!(
        fixture.store.upload(account, first).is_ok(),
        "not theirs to remove"
    );
    fixture
        .store
        .remove_uploads(account, &[first])
        .expect("remove");
    assert!(fixture.store.upload(account, first).is_err());
    fixture.store.remove_old_uploads(NOW + 11).expect("clear");
    assert!(fixture.store.upload(account, second).is_err());
}

#[test]
fn the_fingerprint_follows_one_accounts_mail_only() {
    let mut fixture = fixture();
    let account = account(&fixture);
    let other = fixture
        .store
        .create_account(&address("other@rsalehin24.me"), NOW)
        .expect("account");
    let print = |fixture: &crate::tests::Fixture| {
        fixture
            .store
            .mail_fingerprint(account)
            .expect("fingerprint")
    };
    let empty = print(&fixture);
    let message = deliver(&mut fixture, NOW, Flags::default());
    let delivered = print(&fixture);
    assert_ne!(empty, delivered);
    let (_, folder, uid) = fixture
        .store
        .message_place(message)
        .expect("read")
        .expect("place");
    fixture
        .store
        .set_flags(folder, uid, Flags::SEEN)
        .expect("flags");
    let seen = print(&fixture);
    assert_ne!(delivered, seen);
    let label = fixture.store.create_label(account, "Work").expect("label");
    let labelled = print(&fixture);
    assert_ne!(seen, labelled);
    fixture
        .store
        .set_label((account, label), message, true)
        .expect("on");
    assert_ne!(labelled, print(&fixture));
    let before = print(&fixture);
    fixture.store.create_label(other, "Theirs").expect("label");
    assert_eq!(
        before,
        print(&fixture),
        "another account's change is not ours"
    );
}

#[test]
fn settings_are_kept_and_a_conversation_gathers_its_thread() {
    let mut fixture = fixture();
    let account = account(&fixture);
    assert_eq!(
        fixture.store.account_settings(account).expect("read"),
        (String::new(), String::new())
    );
    fixture
        .store
        .set_account_settings(account, ("Reyan", "-- \nReyan"), NOW)
        .expect("save");
    assert_eq!(
        fixture.store.account_settings(account).expect("read"),
        ("Reyan".to_owned(), "-- \nReyan".to_owned())
    );
    assert!(matches!(
        fixture.store.account_settings(AccountId(-1)),
        Err(StoreError::NotFound)
    ));

    let first = deliver(&mut fixture, NOW, Flags::default());
    let second = deliver(&mut fixture, NOW + 1, Flags::default());
    let alone = deliver(&mut fixture, NOW + 2, Flags::default());
    for (id, thread, date) in [(first, "t1", 2), (second, "t1", 1), (alone, "", 3)] {
        let (mut index, search) = entry("x");
        index.thread = thread.to_owned();
        index.date = date;
        fixture
            .store
            .save_index(id, (&index, &search))
            .expect("index");
    }
    let ids = |listed: Vec<crate::Listed>| listed.iter().map(|item| item.id).collect::<Vec<_>>();
    assert_eq!(
        ids(fixture.store.conversation(account, first).expect("thread")),
        [second, first]
    );
    assert_eq!(
        ids(fixture.store.conversation(account, alone).expect("alone")),
        [alone]
    );
    let other = fixture
        .store
        .create_account(&address("other@rsalehin24.me"), NOW)
        .expect("account");
    assert!(matches!(
        fixture.store.conversation(other, first),
        Err(StoreError::NotFound)
    ));
}

#[test]
fn the_unread_view_leaves_out_read_mail_trash_and_junk() {
    let mut fixture = fixture();
    let account = account(&fixture);
    let unread = deliver(&mut fixture, NOW, Flags::default());
    deliver(&mut fixture, NOW + 1, Flags::SEEN);
    let folder = |fixture: &crate::tests::Fixture, name: &str| {
        fixture
            .store
            .folder_id(account, name)
            .expect("read")
            .expect("folder")
    };
    for name in ["Trash", "Junk"] {
        let target = folder(&fixture, name);
        fixture
            .store
            .deliver(
                target,
                crate::NewMessage {
                    bytes: b"Subject: x\r\n\r\nx\r\n",
                    internal_date: NOW,
                    flags: Flags::default(),
                },
            )
            .expect("deliver");
    }
    let page = fixture.store.unread_page(account, (0, 10)).expect("page");
    assert_eq!(page.total, 1);
    assert_eq!(
        page.items.iter().map(|item| item.id).collect::<Vec<_>>(),
        [unread]
    );
}

#[test]
fn a_label_takes_its_senders_mail_now_and_when_indexed_later() {
    let mut fixture = fixture();
    let account = account(&fixture);
    let index = |fixture: &mut crate::tests::Fixture, id: i64, from: &str| {
        let (mut entry, search) = entry("x");
        entry.from_address = from.to_owned();
        fixture
            .store
            .save_index(id, (&entry, &search))
            .expect("index");
    };
    let earlier = deliver(&mut fixture, NOW, Flags::default());
    index(&mut fixture, earlier, "Bob@Example.org");
    let other = deliver(&mut fixture, NOW + 1, Flags::default());
    index(&mut fixture, other, "ann@example.net");
    let label = fixture
        .store
        .create_label(account, "Clients")
        .expect("label");

    assert_eq!(
        fixture
            .store
            .add_label_sender((account, label), "BOB@example.org")
            .expect("add"),
        1
    );
    assert_eq!(
        fixture.store.message_labels(earlier).expect("labels"),
        [label]
    );
    assert!(
        fixture
            .store
            .message_labels(other)
            .expect("labels")
            .is_empty()
    );
    assert_eq!(
        fixture.store.label_senders(account).expect("senders"),
        [(label, "bob@example.org".to_owned())]
    );

    let later = deliver(&mut fixture, NOW + 2, Flags::default());
    index(&mut fixture, later, "bob@example.org");
    assert_eq!(fixture.store.apply_label_senders(later).expect("apply"), 1);
    assert_eq!(
        fixture.store.message_labels(later).expect("labels"),
        [label]
    );

    // Another account cannot use or change this label's senders.
    let stranger = fixture
        .store
        .create_account(&address("other@rsalehin24.me"), NOW)
        .expect("account");
    assert!(matches!(
        fixture
            .store
            .add_label_sender((stranger, label), "x@example.org"),
        Err(StoreError::NotFound)
    ));
    assert!(matches!(
        fixture
            .store
            .remove_label_sender((stranger, label), "bob@example.org"),
        Err(StoreError::NotFound)
    ));

    fixture
        .store
        .remove_label_sender((account, label), "Bob@example.org")
        .expect("remove");
    assert!(
        fixture
            .store
            .label_senders(account)
            .expect("senders")
            .is_empty()
    );
    assert_eq!(
        fixture.store.message_labels(earlier).expect("labels"),
        [label],
        "what was labelled stays"
    );
    let last = deliver(&mut fixture, NOW + 3, Flags::default());
    index(&mut fixture, last, "bob@example.org");
    assert_eq!(fixture.store.apply_label_senders(last).expect("apply"), 0);
}

#[test]
fn two_step_is_offered_enabled_used_once_and_turned_off() {
    let mut fixture = fixture();
    let account = account(&fixture);
    let me = address("mail@rsalehin24.me");
    assert_eq!(fixture.store.two_step(account).expect("read"), None);
    fixture
        .store
        .offer_two_step(account, "sealed-1", NOW)
        .expect("offer");
    fixture
        .store
        .offer_two_step(account, "sealed-2", NOW)
        .expect("a new offer replaces it");
    assert!(!fixture.store.two_step_enabled(&me).expect("read"));
    let codes = [
        crate::secret_hash("code-one"),
        crate::secret_hash("code-two"),
    ];
    fixture
        .store
        .enable_two_step(account, (100, &codes), NOW)
        .expect("enable");
    let state = fixture
        .store
        .two_step(account)
        .expect("read")
        .expect("state");
    assert_eq!(
        (state.sealed_secret.as_str(), state.enabled, state.last_step),
        ("sealed-2", true, 100)
    );
    assert!(fixture.store.two_step_enabled(&me).expect("read"));
    assert!(matches!(
        fixture.store.offer_two_step(account, "x", NOW),
        Err(StoreError::RequestConflict)
    ));

    assert!(
        !fixture
            .store
            .use_two_step_step(account, 100)
            .expect("replay"),
        "a step works once"
    );
    assert!(fixture.store.use_two_step_step(account, 101).expect("next"));
    assert!(
        fixture
            .store
            .use_recovery_code(account, "code-one")
            .expect("code")
    );
    assert!(
        !fixture
            .store
            .use_recovery_code(account, "code-one")
            .expect("again"),
        "a code works once"
    );
    assert_eq!(fixture.store.recovery_codes_left(account).expect("left"), 1);

    let id = fixture
        .store
        .create_app_password(account, ("Phone", "app-secret"), NOW)
        .expect("create");
    assert_eq!(
        fixture
            .store
            .app_password_account(&me, "app-secret", NOW + 5)
            .expect("check"),
        Some(account)
    );
    assert_eq!(
        fixture
            .store
            .app_password_account(&me, "wrong", NOW)
            .expect("check"),
        None
    );
    let listed = fixture.store.app_passwords(account).expect("list");
    assert_eq!(
        (
            listed.len(),
            listed.first().and_then(|entry| entry.last_used)
        ),
        (1, Some(NOW + 5))
    );

    assert!(fixture.store.disable_two_step(account).expect("off"));
    assert!(
        !fixture
            .store
            .disable_two_step(account)
            .expect("already off")
    );
    assert!(!fixture.store.two_step_enabled(&me).expect("read"));
    assert_eq!(fixture.store.recovery_codes_left(account).expect("left"), 0);
    fixture
        .store
        .delete_app_password(account, id)
        .expect("delete");
    assert!(matches!(
        fixture.store.delete_app_password(account, id),
        Err(StoreError::NotFound)
    ));
}

#[test]
fn label_counts_count_the_accounts_labelled_mail() {
    let mut fixture = fixture();
    let account = account(&fixture);
    let first = deliver(&mut fixture, NOW, Flags::default());
    let second = deliver(&mut fixture, NOW + 1, Flags::default());
    let busy = fixture.store.create_label(account, "Busy").expect("label");
    let quiet = fixture.store.create_label(account, "Quiet").expect("label");
    for message in [first, second] {
        fixture
            .store
            .set_label((account, busy), message, true)
            .expect("on");
    }
    let mut counts = fixture.store.label_counts(account).expect("counts");
    counts.sort_unstable();
    assert_eq!(counts, [(busy, 2), (quiet, 0)]);
}

#[test]
fn the_owner_requires_two_step_for_a_mailbox() {
    let mut fixture = fixture();
    let account = account(&fixture);
    let me = address("mail@rsalehin24.me");
    assert!(!fixture.store.two_step_required(account).expect("read"));
    fixture
        .store
        .set_two_step_required(&me, true)
        .expect("require");
    assert!(fixture.store.two_step_required(account).expect("read"));
    fixture
        .store
        .set_two_step_required(&me, false)
        .expect("release");
    assert!(!fixture.store.two_step_required(account).expect("read"));
    assert!(matches!(
        fixture
            .store
            .set_two_step_required(&address("nobody@rsalehin24.me"), true),
        Err(StoreError::NotFound)
    ));
}
