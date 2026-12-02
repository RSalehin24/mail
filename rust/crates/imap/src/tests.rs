//! Conversations with the session, written as the lines a client sends and reads.

use mailadmin_core::Address;
use mailadmin_store::{AccountId, Flags, NewMessage, Store, Uid};

use crate::{Action, Context, Response, Session, Tag, parse};

const NOW: i64 = 1_764_547_200; // 2025-12-01T00:00:00Z

const MULTIPART: &str = "From: =?utf-8?q?J=C3=BCrgen?= <j@sender.example>\r\n\
    To: Mail <mail@rsalehin24.me>, other@rsalehin24.me\r\n\
    Subject: =?utf-8?q?Gr=C3=BC=C3=9Fe?=\r\n\
    Date: Mon, 01 Dec 2025 10:00:00 +0600\r\n\
    Message-ID: <m1@sender.example>\r\n\
    MIME-Version: 1.0\r\n\
    Content-Type: multipart/mixed; boundary=\"b\"\r\n\
    \r\n\
    --b\r\n\
    Content-Type: text/plain; charset=utf-8\r\n\
    Content-Transfer-Encoding: quoted-printable\r\n\
    \r\n\
    Sch=C3=B6ne words here\r\n\
    --b\r\n\
    Content-Type: message/rfc822\r\n\
    \r\n\
    Subject: inner\r\n\
    From: x@y.example\r\n\
    \r\n\
    inner body\r\n\
    --b\r\n\
    Content-Type: application/pdf; name=\"a.pdf\"\r\n\
    Content-Disposition: attachment; filename=\"a.pdf\"\r\n\
    Content-Transfer-Encoding: base64\r\n\
    \r\n\
    JVBERi0=\r\n\
    --b--\r\n";

struct Client {
    _directory: tempfile::TempDir,
    store: Store,
    session: Session,
    account: AccountId,
    tag: u32,
}

impl Client {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("temporary directory");
        let mut store = Store::open(directory.path()).expect("open");
        store
            .ensure_primary_domain("rsalehin24.me", NOW)
            .expect("domain");
        let address = Address::parse("mail@rsalehin24.me").expect("address");
        let account = store.create_account(&address, NOW).expect("account");
        Self {
            _directory: directory,
            store,
            session: Session::new(),
            account,
            tag: 0,
        }
    }

    fn signed_in() -> Self {
        let mut client = Self::new();
        let reply = client.send("LOGIN mail@rsalehin24.me secret");
        assert!(reply.contains("OK"), "{reply}");
        client
    }

    fn deliver(&mut self, folder: &str, bytes: &str) -> Uid {
        let folder = self
            .store
            .folder_id(self.account, folder)
            .expect("query")
            .expect("folder");
        let message = NewMessage {
            bytes: bytes.as_bytes(),
            internal_date: NOW,
            flags: Flags::default(),
        };
        self.store.deliver(folder, message).expect("deliver")
    }

    /// Signed in with the multipart message and a plain one in the selected INBOX.
    fn reading() -> Self {
        let mut client = Self::signed_in();
        client.deliver("INBOX", MULTIPART);
        client.deliver(
            "INBOX",
            "Subject: plain\r\nDate: Tue, 02 Dec 2025 00:00:00 +0000\r\n\r\nhello world\r\n",
        );
        let reply = client.send("SELECT INBOX");
        assert!(reply.contains("2 EXISTS"), "{reply}");
        client
    }

    /// Sends one command (without tag and CR LF) and returns everything that comes back.
    /// Every password is accepted.
    fn send(&mut self, command: &str) -> String {
        self.tag += 1;
        let line = format!("a{} {command}\r\n", self.tag);
        let command =
            parse::command(line.as_bytes()).unwrap_or_else(|error| panic!("{line:?}: {error:?}"));
        let context = Context {
            store: &mut self.store,
            now: NOW,
        };
        let responses = match self.session.command(command, context) {
            Action::Respond(responses) | Action::Logout(responses) => responses,
            Action::Authenticate(login) => {
                vec![self.session.logged_in(&login.tag, Some(self.account))]
            }
            Action::Stream(mut job) => {
                let mut responses = Vec::new();
                while let Some(more) = self.session.stream_next(&mut job, &mut self.store) {
                    responses.extend(more);
                }
                responses
            }
        };
        let reply = wire(&responses);
        record(&line, &reply);
        reply
    }

    /// The tagged line of the reply.
    fn status(&mut self, command: &str) -> String {
        let reply = self.send(command);
        let prefix = format!("a{} ", self.tag);
        reply
            .lines()
            .find_map(|line| line.strip_prefix(&prefix))
            .unwrap_or_else(|| panic!("no tagged reply in {reply}"))
            .to_owned()
    }
}

fn wire(responses: &[Response]) -> String {
    let bytes: Vec<u8> = responses
        .iter()
        .flat_map(|response| response.as_bytes().to_vec())
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[test]
fn nothing_but_signing_in_is_allowed_before_signing_in() {
    let mut client = Client::new();
    assert!(client.send("CAPABILITY").contains("AUTH=PLAIN"));
    for command in [
        "SELECT INBOX",
        "LIST \"\" \"*\"",
        "FETCH 1 FLAGS",
        "STATUS INBOX (MESSAGES)",
    ] {
        assert!(client.status(command).starts_with("BAD"), "{command}");
    }
    assert!(client.status("NOOP").starts_with("OK"));
}

#[test]
fn the_greeting_and_capabilities_name_what_is_offered() {
    let mut client = Client::signed_in();
    let reply = client.send("CAPABILITY");
    for capability in [
        "IMAP4REV1",
        "UIDPLUS",
        "IDLE",
        "NAMESPACE",
        "UNSELECT",
        "LITERAL+",
        "SPECIAL-USE",
        "CHILDREN",
        "MOVE",
        "ENABLE",
        "ID",
        "AUTH=PLAIN",
        "SASL-IR",
    ] {
        assert!(
            reply.to_ascii_uppercase().contains(capability),
            "{capability}: {reply}"
        );
    }
    assert!(
        client
            .send("NAMESPACE")
            .contains("* NAMESPACE ((\"\" \"/\")) NIL NIL")
    );
    assert!(client.send("ID NIL").contains("mailadmin"));
}

#[test]
fn plain_credentials_are_read_from_the_authenticate_data() {
    let tag = || Tag::parse(b"t").expect("tag");
    let login = Session::plain_login(tag(), b"\0mail@rsalehin24.me\0pw").expect("login");
    assert_eq!(login.password.expose(), "pw");
    assert!(login.address.is_some());
    let unknown = Session::plain_login(tag(), b"\0nobody\0pw").expect("login");
    assert!(unknown.address.is_none());
    for bad in [
        &b"other@x\0mail@rsalehin24.me\0pw"[..],
        b"mail@rsalehin24.me\0pw",
        b"\0a\0b\0c",
        b"\xff\0a\0b",
    ] {
        assert!(Session::plain_login(tag(), bad).is_none(), "{bad:?}");
    }
}

#[test]
fn list_shows_special_use_children_and_missing_parents() {
    let mut client = Client::signed_in();
    assert!(client.status("CREATE Work/2026/Q1").starts_with("OK"));
    let all = client.send("LIST \"\" \"*\"");
    assert!(all.contains("\\Sent"), "{all}");
    assert!(all.contains("Work/2026/Q1"), "{all}");
    let top = client.send("LIST \"\" \"%\"");
    assert!(top.contains("INBOX") && !top.contains("Work/2026"), "{top}");
    assert!(top.contains("HasChildren"), "{top}");
    assert!(client.send("LIST \"\" \"\"").contains("\\Noselect"));
    assert!(client.send("LIST Work/ \"%\"").contains("Work/2026"));

    assert!(client.status("DELETE Work").starts_with("OK"));
    let after = client.send("LIST \"\" \"Work\"");
    assert!(
        after.contains("\\Noselect") && after.contains("HasChildren"),
        "{after}"
    );
}

#[test]
fn mailbox_changes_report_why_they_fail() {
    let mut client = Client::signed_in();
    assert!(client.status("CREATE Notes/").starts_with("OK"));
    for (command, code) in [
        ("CREATE Notes", "ALREADYEXISTS"),
        ("CREATE inbox", "ALREADYEXISTS"),
        ("DELETE INBOX", "CANNOT"),
        ("DELETE Sent", "CANNOT"),
        ("RENAME INBOX Old", "CANNOT"),
        ("DELETE Nowhere", "NONEXISTENT"),
        ("SELECT Nowhere", "NONEXISTENT"),
        ("RENAME Notes Sent", "ALREADYEXISTS"),
        ("SUBSCRIBE Nowhere", "NONEXISTENT"),
    ] {
        let reply = client.status(command);
        assert!(
            reply.starts_with("NO") && reply.contains(code),
            "{command}: {reply}"
        );
    }
    assert!(client.status("RENAME Notes Journal").starts_with("OK"));
    assert!(client.status("UNSUBSCRIBE Journal").starts_with("OK"));
    let subscribed = client.send("LSUB \"\" \"*\"");
    assert!(!subscribed.contains("Journal") && subscribed.contains("INBOX"));
}

#[test]
fn select_and_status_describe_the_mailbox() {
    let mut client = Client::signed_in();
    client.deliver("INBOX", "Subject: one\r\n\r\n");
    let status = client.send("STATUS INBOX (MESSAGES UNSEEN UIDNEXT UIDVALIDITY RECENT)");
    assert!(
        status.contains("MESSAGES 1") && status.contains("UNSEEN 1"),
        "{status}"
    );
    assert!(status.contains("UIDNEXT 2"), "{status}");
    let selected = client.send("SELECT INBOX");
    for expected in [
        "1 EXISTS",
        "0 RECENT",
        "[UNSEEN 1]",
        "[UIDNEXT 2]",
        "[UIDVALIDITY",
        "[READ-WRITE]",
    ] {
        assert!(selected.contains(expected), "{expected}: {selected}");
    }
    assert!(client.send("EXAMINE INBOX").contains("[READ-ONLY]"));
    assert!(client.status("STORE 1 +FLAGS (\\Seen)").starts_with("NO"));
    assert!(client.status("EXPUNGE").starts_with("NO"));
    // A failed SELECT leaves nothing selected.
    client.send("SELECT Nowhere");
    assert!(client.status("FETCH 1 FLAGS").starts_with("BAD"));
}

#[test]
fn envelope_and_body_structure_describe_the_message_as_written() {
    let mut client = Client::reading();
    let envelope = client.send("FETCH 1 ENVELOPE");
    assert!(
        envelope.contains("=?utf-8?q?Gr=C3=BC=C3=9Fe?="),
        "{envelope}"
    );
    assert!(
        envelope.contains("((\"=?utf-8?q?J=C3=BCrgen?=\" NIL \"j\" \"sender.example\"))"),
        "{envelope}"
    );
    assert!(
        envelope.contains(
            "(\"Mail\" NIL \"mail\" \"rsalehin24.me\")(NIL NIL \"other\" \"rsalehin24.me\")"
        ),
        "{envelope}"
    );

    let structure = client.send("FETCH 1 BODYSTRUCTURE");
    let lower = structure.to_ascii_lowercase();
    for expected in [
        "(\"text\" \"plain\" (\"charset\" \"utf-8\") nil nil \"quoted-printable\"",
        "(\"message\" \"rfc822\"",
        "\"inner\"",
        "(\"application\" \"pdf\" (\"name\" \"a.pdf\")",
        "(\"attachment\" (\"filename\" \"a.pdf\"))",
        "\"mixed\" (\"boundary\" \"b\")",
    ] {
        assert!(lower.contains(expected), "{expected}: {structure}");
    }
    let plain = client.send("FETCH 2 BODY");
    assert!(
        plain
            .to_ascii_lowercase()
            .contains("(\"text\" \"plain\" (\"charset\" \"us-ascii\") nil nil \"7bit\" 13 1)"),
        "{plain}"
    );
}

#[test]
fn sections_return_exactly_those_bytes() {
    let mut client = Client::reading();
    for (section, expected) in [
        ("1", "Sch=C3=B6ne words here"),
        ("2", "Subject: inner\r\nFrom: x@y.example\r\n\r\ninner body"),
        ("2.HEADER", "Subject: inner\r\nFrom: x@y.example\r\n\r\n"),
        ("2.TEXT", "inner body"),
        ("2.1", "inner body"),
        ("3", "JVBERi0="),
        (
            "HEADER.FIELDS (SUBJECT date)",
            "Subject: =?utf-8?q?Gr=C3=BC=C3=9Fe?=\r\nDate: Mon, 01 Dec 2025 10:00:00 +0600\r\n\r\n",
        ),
    ] {
        let reply = client.send(&format!("FETCH 1 BODY.PEEK[{section}]"));
        let literal = format!("{{{}}}\r\n{expected})", expected.len());
        let quoted = format!("\"{expected}\")");
        assert!(
            reply.contains(&literal) || reply.contains(&quoted),
            "{section}: {reply}"
        );
    }
    let mime = client.send("FETCH 1 BODY.PEEK[3.MIME]");
    assert!(mime.contains("Content-Disposition: attachment"), "{mime}");
    assert!(client.send("FETCH 1 BODY.PEEK[9]").contains("BODY[9] NIL"));
    let partial = client.send("FETCH 2 BODY.PEEK[TEXT]<6.5>");
    assert!(
        partial.contains("<6>") && partial.contains("world"),
        "{partial}"
    );
    let past = client.send("FETCH 2 BODY.PEEK[TEXT]<999.5>");
    assert!(past.contains("\"\""), "{past}");
}

#[test]
fn reading_a_body_marks_it_seen_and_peeking_does_not() {
    let mut client = Client::reading();
    let peek = client.send("FETCH 2 (FLAGS BODY.PEEK[])");
    assert!(peek.contains("FLAGS ()"), "{peek}");
    let read = client.send("FETCH 2 BODY[TEXT]");
    assert!(read.contains("\\Seen"), "{read}");
    assert!(client.send("FETCH 2 FLAGS").contains("FLAGS (\\Seen)"));
    client.send("EXAMINE INBOX");
    assert!(!client.send("FETCH 1 BODY[TEXT]").contains("\\Seen"));
}

#[test]
fn fetch_macros_and_uid_fetch() {
    let mut client = Client::reading();
    let all = client.send("FETCH 2 ALL");
    assert!(
        all.contains("INTERNALDATE \"01-Dec-2025 00:00:00 +0000\""),
        "{all}"
    );
    assert!(
        all.contains("RFC822.SIZE") && all.contains("ENVELOPE"),
        "{all}"
    );
    let by_uid = client.send("UID FETCH 2:* FLAGS");
    assert!(by_uid.contains("* 2 FETCH (UID 2 FLAGS ())"), "{by_uid}");
    // A UID past the end still names the last message through `*`, nothing without it.
    assert!(client.send("UID FETCH 99:* UID").contains("UID 2"));
    assert!(!client.send("UID FETCH 99 UID").contains("FETCH (UID"));
}

#[test]
fn store_changes_flags_and_keywords() {
    let mut client = Client::reading();
    let added = client.send("STORE 1 +FLAGS (\\Flagged $Label1)");
    assert!(
        added.contains("\\Flagged") && added.contains("$Label1"),
        "{added}"
    );
    let silent = client.send("STORE 1 +FLAGS.SILENT (\\Seen)");
    assert!(!silent.contains("FETCH"), "{silent}");
    let removed = client.send("UID STORE 1 -FLAGS (\\Flagged)");
    assert!(
        removed.contains("UID 1") && !removed.contains("\\Flagged"),
        "{removed}"
    );
    let replaced = client.send("STORE 1 FLAGS ()");
    assert!(replaced.contains("FLAGS ()"), "{replaced}");
    assert!(
        client
            .status("STORE 1 +FLAGS (\\Unknown)")
            .starts_with("NO")
    );
}

#[test]
fn a_keyword_is_listed_in_flags_before_any_message_shows_it() {
    let mut client = Client::reading();
    let stored = client.send("STORE 1 +FLAGS ($New)");
    let listed = stored.find("* FLAGS (").expect("FLAGS");
    assert!(
        listed < stored.find("* 1 FETCH").expect("FETCH"),
        "{stored}"
    );
    assert!(stored.contains("$New)\r\n"), "{stored}");
    // Already announced: not repeated.
    assert!(
        !client
            .send("STORE 2 +FLAGS.SILENT ($New)")
            .contains("* FLAGS")
    );
    assert!(
        client
            .send("STORE 2 +FLAGS.SILENT ($Other)")
            .contains("* FLAGS")
    );
    // A later SELECT lists what the folder holds.
    assert!(client.send("SELECT INBOX").contains("$New $Other)"));

    // A keyword set by someone else.
    let inbox = client
        .store
        .folder_id(client.account, "INBOX")
        .expect("query")
        .expect("inbox");
    client
        .store
        .set_keywords(inbox, Uid(1), &["$Theirs".to_owned()])
        .expect("keywords");
    let noop = client.send("NOOP");
    let listed = noop.find("* FLAGS (").expect("FLAGS");
    assert!(listed < noop.find("* 1 FETCH").expect("FETCH"), "{noop}");
}

#[test]
fn search_finds_by_flags_headers_text_dates_and_sets() {
    let mut client = Client::reading();
    client.send("STORE 1 +FLAGS (\\Seen $Work)");
    for (keys, found) in [
        ("ALL", "1 2"),
        ("SEEN", "1"),
        ("UNSEEN", "2"),
        ("KEYWORD $work", "1"),
        ("FROM sender.example", "1"),
        ("FROM \"j\"", "1"),
        ("SUBJECT plain", "2"),
        ("HEADER Message-ID \"\"", "1"),
        ("HEADER message-id m1@", "1"),
        ("BODY hello", "2"),
        ("BODY \"words here\"", "1"),
        ("TEXT inner", "1"),
        ("NOT BODY hello", "1"),
        ("OR SUBJECT plain FROM sender", "1 2"),
        ("UNSEEN SUBJECT plain", "2"),
        ("SENTON 2-Dec-2025", "2"),
        ("SENTBEFORE 2-Dec-2025", "1"),
        ("SINCE 1-Dec-2025", "1 2"),
        ("BEFORE 1-Dec-2025", ""),
        ("LARGER 500", "1"),
        ("SMALLER 500", "2"),
        ("2", "2"),
        ("UID 1", "1"),
        ("NEW", ""),
        ("OLD", "1 2"),
    ] {
        let reply = client.send(&format!("SEARCH {keys}"));
        let line = reply.lines().next().unwrap_or_default();
        let expected = if found.is_empty() {
            "* SEARCH".to_owned()
        } else {
            format!("* SEARCH {found}")
        };
        assert_eq!(line, expected, "{keys}");
    }
    assert!(
        client
            .send("SEARCH CHARSET UTF-8 SUBJECT plain")
            .contains("* SEARCH 2")
    );
    assert!(
        client
            .status("SEARCH CHARSET KOI8-R ALL")
            .contains("BADCHARSET")
    );
}

#[test]
fn copy_move_and_expunge_report_uids_and_sequence_numbers() {
    let mut client = Client::reading();
    let copied = client.send("COPY 1:2 Archive");
    assert!(
        copied.contains("[COPYUID") && copied.contains("1,2 1,2]"),
        "{copied}"
    );
    assert!(client.status("COPY 1 Nowhere").contains("TRYCREATE"));

    let moved = client.send("UID MOVE 1 Trash");
    let copyuid = moved.find("[COPYUID").expect("COPYUID");
    let expunge = moved.find("* 1 EXPUNGE").expect("EXPUNGE");
    assert!(copyuid < expunge, "{moved}");

    client.send("STORE 1 +FLAGS.SILENT (\\Deleted)");
    let expunged = client.send("EXPUNGE");
    assert!(expunged.contains("* 1 EXPUNGE"), "{expunged}");
    assert!(
        client
            .send("STATUS INBOX (MESSAGES)")
            .contains("MESSAGES 0")
    );
    assert!(
        client
            .send("STATUS Archive (MESSAGES)")
            .contains("MESSAGES 2")
    );
    assert!(
        client
            .send("STATUS Trash (MESSAGES)")
            .contains("MESSAGES 1")
    );
}

#[test]
fn uid_expunge_removes_only_the_named_messages_and_close_is_silent() {
    let mut client = Client::reading();
    client.send("STORE 1:2 +FLAGS.SILENT (\\Deleted)");
    let one = client.send("UID EXPUNGE 2");
    assert!(
        one.contains("* 2 EXPUNGE") && !one.contains("* 1 EXPUNGE"),
        "{one}"
    );
    let closed = client.send("CLOSE");
    assert!(!closed.contains("EXPUNGE"), "{closed}");
    assert!(
        client
            .send("STATUS INBOX (MESSAGES)")
            .contains("MESSAGES 0")
    );
}

#[test]
fn unselect_keeps_deleted_messages() {
    let mut client = Client::reading();
    client.send("STORE 1 +FLAGS.SILENT (\\Deleted)");
    assert!(client.status("UNSELECT").starts_with("OK"));
    assert!(
        client
            .send("STATUS INBOX (MESSAGES)")
            .contains("MESSAGES 2")
    );
}

#[test]
fn append_stores_the_message_with_flags_and_date() {
    let mut client = Client::signed_in();
    client.send("SELECT Sent");
    let message = "Subject: sent\r\n\r\nbody\r\n";
    let reply = client.send(&format!(
        "APPEND Sent (\\Seen $Sent) \"02-Jan-2025 03:04:05 +0000\" {{{}}}\r\n{message}",
        message.len()
    ));
    assert!(
        reply.contains("1 EXISTS") && reply.contains("[APPENDUID"),
        "{reply}"
    );
    let fetched = client.send("FETCH 1 (FLAGS INTERNALDATE BODY.PEEK[])");
    assert!(
        fetched.contains("\\Seen") && fetched.contains("$Sent"),
        "{fetched}"
    );
    assert!(fetched.contains("02-Jan-2025 03:04:05"), "{fetched}");
    assert!(fetched.contains(message), "{fetched}");
    assert!(
        client
            .status("APPEND Nowhere {1}\r\nx")
            .contains("TRYCREATE")
    );
}

#[test]
fn changes_by_others_are_told_at_the_right_moments() {
    let mut client = Client::reading();
    let inbox = client
        .store
        .folder_id(client.account, "INBOX")
        .expect("query")
        .expect("inbox");
    // Someone else removes the first message, reads the second and delivers a third.
    client
        .store
        .set_flags(inbox, Uid(1), Flags::DELETED)
        .expect("flags");
    client.store.expunge(inbox, None).expect("expunge");
    client
        .store
        .set_flags(inbox, Uid(2), Flags::SEEN)
        .expect("flags");
    client.deliver("INBOX", "Subject: third\r\n\r\n");

    // During FETCH no message may disappear: the numbers must keep meaning the same.
    let fetched = client.send("FETCH 1:2 FLAGS");
    assert!(!fetched.contains("EXPUNGE"), "{fetched}");
    assert!(fetched.contains("3 EXISTS"), "{fetched}");
    assert!(fetched.contains("* 2 FETCH (FLAGS (\\Seen)"), "{fetched}");
    assert!(!fetched.contains("* 1 FETCH"), "{fetched}");

    let noop = client.send("NOOP");
    assert!(noop.contains("* 1 EXPUNGE"), "{noop}");
    assert!(client.send("SEARCH ALL").contains("* SEARCH 1 2"));
}

#[test]
fn a_huge_sequence_set_is_harmless() {
    let mut client = Client::reading();
    assert!(client.send("FETCH 1:4294967295 UID").contains("UID 2"));
}

fn inbox(client: &Client) -> mailadmin_store::FolderId {
    client
        .store
        .folder_id(client.account, "INBOX")
        .expect("query")
        .expect("inbox")
}

#[test]
fn a_repeated_item_is_answered_once_and_overlapping_sections_are_refused() {
    let mut client = Client::signed_in();
    let body = format!("Subject: big\r\n\r\n{}\r\n", "x".repeat(200_000));
    client.deliver("INBOX", &body);
    client.send("SELECT INBOX");
    let repeated = vec!["BODY.PEEK[]"; 100].join(" ");
    let reply = client.send(&format!("FETCH 1 ({repeated})"));
    assert!(reply.len() < body.len() + 1024, "{}", reply.len());
    // Different sections that each repeat most of the message.
    let overlapping: Vec<String> = (0..10)
        .map(|from| format!("BODY.PEEK[]<{from}.200000>"))
        .collect();
    let reply = client.status(&format!("FETCH 1 ({})", overlapping.join(" ")));
    assert!(reply.starts_with("NO"), "{reply}");
    let many: Vec<String> = (0..40)
        .map(|from| format!("BODY.PEEK[]<{from}.1>"))
        .collect();
    assert!(
        client
            .status(&format!("FETCH 1 ({})", many.join(" ")))
            .starts_with("BAD")
    );
}

#[test]
fn too_many_search_keys_are_refused() {
    let mut client = Client::reading();
    let keys = vec!["TEXT e"; 101].join(" ");
    assert!(client.status(&format!("SEARCH {keys}")).starts_with("BAD"));
    let keys = vec!["TEXT e"; 50].join(" ");
    assert!(client.status(&format!("SEARCH {keys}")).starts_with("OK"));
}

#[test]
fn marking_read_during_a_fetch_keeps_what_others_set_meanwhile() {
    let mut client = Client::reading();
    let inbox = inbox(&client);
    client.tag += 1;
    let line = format!("a{} FETCH 1:2 BODY[]\r\n", client.tag);
    let command = parse::command(line.as_bytes()).expect("command");
    let context = Context {
        store: &mut client.store,
        now: NOW,
    };
    let Action::Stream(mut job) = client.session.command(command, context) else {
        panic!("a job");
    };
    client.session.stream_next(&mut job, &mut client.store);
    client
        .store
        .set_flags(inbox, Uid(2), Flags::FLAGGED)
        .expect("flags");
    while client
        .session
        .stream_next(&mut job, &mut client.store)
        .is_some()
    {}
    let message = client
        .store
        .message(inbox, Uid(2))
        .expect("query")
        .expect("message");
    assert!(
        message.flags.contains(Flags::FLAGGED.with(Flags::SEEN)),
        "{message:?}"
    );
}

#[test]
fn uid_commands_ignore_messages_that_are_already_gone() {
    let mut client = Client::reading();
    let inbox = inbox(&client);
    client.store.remove(inbox, Uid(1)).expect("remove");
    let reply = client.send("UID MOVE 1:2 Trash");
    assert!(reply.contains("OK"), "{reply}");
    assert!(
        client
            .send("STATUS Trash (MESSAGES)")
            .contains("MESSAGES 1")
    );
}

#[test]
fn only_real_changes_are_reported_to_others() {
    let mut client = Client::reading();
    client.session.take_changed();
    for command in [
        "NOOP",
        "CAPABILITY",
        "FETCH 1 FLAGS",
        "SEARCH ALL",
        "LIST \"\" *",
        "SELECT INBOX",
    ] {
        client.send(command);
        assert!(!client.session.take_changed(), "{command}");
    }
    for command in [
        "STORE 1 +FLAGS (\\Seen)",
        "FETCH 2 BODY[]",
        "COPY 1 Archive",
    ] {
        client.send(command);
        assert!(client.session.take_changed(), "{command}");
    }
}

/// The message is marked read before the reply turns out to be too large, so others must
/// still hear of it.
#[test]
fn a_refused_fetch_that_marked_a_message_is_reported() {
    let mut client = Client::signed_in();
    let body = "x".repeat(100_000);
    client.deliver("INBOX", &format!("Subject: big\r\n\r\n{body}\r\n"));
    client.send("SELECT INBOX");
    client.session.take_changed();
    let reply = client.status("FETCH 1 (BODY[] RFC822 BODY[TEXT] RFC822.TEXT)");
    assert!(reply.contains("too much data"), "{reply}");
    assert!(client.session.take_changed());
    assert!(client.send("FETCH 1 FLAGS").contains("\\Seen"));
}

#[test]
fn a_message_part_without_a_message_is_described_as_bytes() {
    let mut client = Client::signed_in();
    client.deliver("INBOX", "Content-Type: message/rfc822\r\n\r\n");
    client.send("SELECT INBOX");
    let structure = client.send("FETCH 1 BODYSTRUCTURE").to_ascii_lowercase();
    assert!(
        structure.contains("\"application\" \"octet-stream\""),
        "{structure}"
    );
}

#[test]
fn sections_below_a_plain_part_do_not_exist() {
    let mut client = Client::reading();
    assert!(client.send("FETCH 2 BODY.PEEK[1]").contains("hello world"));
    assert!(client.send("FETCH 2 BODY.PEEK[1.1]").contains("NIL"));
    assert!(client.send("FETCH 1 BODY.PEEK[1.1.1]").contains("NIL"));
}

#[test]
fn inbox_is_inbox_in_any_case_as_a_parent_too() {
    let mut client = Client::signed_in();
    assert!(client.status("CREATE inbox/child").starts_with("OK"));
    assert!(client.send("LIST \"\" *").contains("INBOX/child"));
}

#[test]
fn nul_bytes_do_not_change_sizes_or_offsets() {
    let mut client = Client::signed_in();
    client.deliver("INBOX", "Subject: n\r\n\r\nab\0cd\0ef\r\n");
    client.send("SELECT INBOX");
    let part = client.send("FETCH 1 BODY.PEEK[TEXT]<0.4>");
    assert!(part.contains("ab?c"), "{part}");
    let whole = client.send("FETCH 1 (RFC822.SIZE BODY.PEEK[])");
    assert!(
        whole.contains("RFC822.SIZE 24") && whole.contains("{24}"),
        "{whole}"
    );
}

#[test]
fn keywords_are_the_same_in_any_case() {
    let mut client = Client::reading();
    client.send("STORE 1 +FLAGS ($Forwarded)");
    let added = client.send("STORE 1 +FLAGS ($FORWARDED)");
    assert_eq!(
        added.to_ascii_lowercase().matches("$forwarded").count(),
        1,
        "{added}"
    );
    let removed = client.send("STORE 1 -FLAGS ($forwarded)");
    assert!(removed.contains("FLAGS ()"), "{removed}");
}

#[test]
fn an_address_without_a_domain_is_not_mistaken_for_a_group() {
    let mut client = Client::signed_in();
    client.deliver("INBOX", "From: somebody\r\n\r\n");
    client.send("SELECT INBOX");
    let envelope = client.send("FETCH 1 ENVELOPE");
    assert!(!envelope.contains("\"somebody\" NIL)"), "{envelope}");
}

#[test]
fn logout_says_goodbye() {
    let mut client = Client::signed_in();
    let reply = client.send("LOGOUT");
    assert!(
        reply.starts_with("* BYE") && reply.contains("OK"),
        "{reply}"
    );
}

fn record(command: &str, reply: &str) {
    use std::io::Write as _;
    let Ok(directory) = std::env::var("IMAP_TRANSCRIPT") else {
        return;
    };
    let name = std::thread::current()
        .name()
        .unwrap_or("x")
        .replace("::", ".");
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(format!("{directory}/{name}"))
        .expect("transcript");
    writeln!(file, "C: {command:?}\nS: {reply:?}").expect("write");
}

#[test]
fn transcript_of_odd_messages_and_names() {
    record("greeting", &wire(&[Session::greeting()]));
    let mut client = Client::signed_in();
    record(
        "login",
        &wire(&[client
            .session
            .logged_in(&Tag::parse(b"t").expect("tag"), None)]),
    );
    let seeds = [
        String::from_utf8_lossy(include_bytes!("../../../fuzz/seeds/imap_message/deeply-nested")).into_owned(),
        String::from_utf8_lossy(include_bytes!("../../../fuzz/seeds/imap_message/multipart")).into_owned(),
        MULTIPART.to_owned(),
        "Subject: sp\u{e9}cial \"quoted\" back\\slash\r\nFrom: \"A \\\"B\\\"\" <a@b.example>, undisclosed:;\r\nContent-Type: text/html; charset=\"u\u{e9}\"\r\n\r\nx\ty\u{7f}\u{1}\r\n".to_owned(),
        "From: grp: a@b.example, c@d.example;\r\nTo: <>\r\nCc:\r\n\r\n".to_owned(),
        "Subject: a\r\n folded\r\nContent-Type: multipart/mixed; boundary=zz\r\nContent-Disposition: inline\r\nContent-ID: <i@d>\r\nContent-Description: d\r\n\r\n".to_owned(),
        "no header at all".to_owned(),
    ];
    for seed in &seeds {
        client.deliver("INBOX", seed);
    }
    client.send("SELECT INBOX");
    for number in 1..=seeds.len() {
        for items in [
            "FULL",
            "(UID FLAGS INTERNALDATE RFC822.SIZE ENVELOPE BODYSTRUCTURE)",
            "(BODY.PEEK[] BODY.PEEK[HEADER] BODY.PEEK[1])",
            "(BODY.PEEK[TEXT] BODY.PEEK[1.MIME] BODY.PEEK[2.1])",
            "(BODY.PEEK[HEADER.FIELDS (Subject From x-y)] BODY.PEEK[HEADER.FIELDS.NOT (Subject)])",
            "(RFC822.HEADER BODY.PEEK[1.2.HEADER]<0.10> BODY.PEEK[2.TEXT])",
        ] {
            client.send(&format!("FETCH {number} {items}"));
        }
    }
    for command in [
        "CREATE \"with space\"",
        "CREATE \"qu\\\"ote\"",
        "CREATE {3}\r\na b",
        "CREATE &AOk-",
        "CREATE a]b",
        "CREATE Parent/child",
        "DELETE Parent",
        "LIST \"\" *",
        "LSUB \"\" %",
        "LIST \"\" \"\"",
        "STATUS \"with space\" (MESSAGES UIDNEXT UIDVALIDITY UNSEEN RECENT)",
        "STATUS inbox (MESSAGES)",
        "STATUS Sent ()",
        "NAMESPACE",
        "ENABLE CONDSTORE",
        "ID (\"name\" \"x\")",
        "CAPABILITY",
        "NOOP",
        "CHECK",
        "SEARCH ALL",
        "SEARCH DELETED",
        "UID SEARCH ALL",
        "STORE 1:3 FLAGS (\\Answered \\Seen kw)",
        "STORE 1 +FLAGS \\Draft \\Flagged",
        "UID COPY 1:2 \"with space\"",
        "UID MOVE 3 Trash",
        "APPEND \"with space\" (\\Seen) \" 1-Feb-2025 23:59:59 -0730\" {5+}\r\nhello",
        "SELECT \"with space\"",
        "FETCH 1:* (INTERNALDATE FLAGS)",
        "EXAMINE INBOX",
        "CLOSE",
        "UNSELECT",
        "SELECT Nowhere",
        "LOGOUT",
    ] {
        client.send(command);
    }
}

#[test]
fn a_header_with_very_many_addresses_gives_a_bounded_envelope() {
    let mut client = Client::signed_in();
    let message = format!(
        "To: {}\r\nSubject: many\r\n\r\nbody\r\n",
        "a,".repeat(500_000)
    );
    client.deliver("INBOX", &message);
    client.send("SELECT INBOX");
    let envelope = client.send("FETCH 1 ENVELOPE");
    assert!(envelope.contains("\"many\""), "{}", &envelope[..200]);
    assert!(envelope.len() < 100_000, "{}", envelope.len());
    // The structure counts against the same budget as message bytes.
    let structure = client.send("FETCH 1 (ENVELOPE BODYSTRUCTURE)");
    assert!(structure.contains("BODYSTRUCTURE"), "{}", structure.len());
}

#[test]
fn inbox_patterns_and_status_ignore_the_case_of_inbox() {
    let mut client = Client::signed_in();
    assert!(client.status("CREATE INBOX/x").starts_with("OK"));
    let listed = client.send("LIST \"\" \"inbox*\"");
    assert!(
        listed.contains("\"/\" INBOX\r\n") && listed.contains("INBOX/x"),
        "{listed}"
    );
    let status = client.send("STATUS inbox/x (MESSAGES)");
    assert!(status.starts_with("* STATUS INBOX/x "), "{status}");
}

#[test]
fn a_lone_word_in_an_address_header_is_a_mailbox_without_host() {
    let mut client = Client::signed_in();
    client.deliver("INBOX", "From: a@b.example\r\nSender: root\r\n\r\nbody\r\n");
    client.send("SELECT INBOX");
    let envelope = client.send("FETCH 1 ENVELOPE");
    assert!(
        envelope.contains("((NIL NIL \"root\" \".MISSING-HOST-NAME.\"))"),
        "{envelope}"
    );
}
