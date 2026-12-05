//! Mail for the webmail checks (R9 10.5) in the fixture's `mail@` mailbox: plain and HTML mail
//! (the HTML one tries a refresh, a remote pixel and a script, all of which must stay off), a
//! message with attachments, a conversation with the user's own reply, a draft, a label, and
//! enough older mail to need a second page. No `Date` headers: each message dates from its
//! arrival, a set time before the fixture starts.

use std::sync::{Arc, Mutex};

use mailadmin_core::Address;
use mailadmin_store::{Flags, FolderId, NewMessage, Store};

const HOUR: i64 = 3600;
const FILLERS: i64 = 64;
const SENDERS: [(&str, &str); 4] = [
    ("Ann Lee", "ann@example.net"),
    ("Bob Kim", "bob@example.org"),
    ("Accounts", "billing@example.com"),
    ("Chloé Martin", "chloe@example.fr"),
];

/// The HTML message whose refresh, pixel and script the checks look for.
pub const NEWSLETTER_SUBJECT: &str = "December news";

fn plain(from: (&str, &str), subject: &str, body: &str) -> String {
    format!(
        "From: {} <{}>\r\nTo: mail@rsalehin24.me\r\nSubject: {subject}\r\n\r\n{body}\r\n",
        from.0, from.1
    )
}

fn newsletter() -> String {
    format!(
        "From: Newsletter <news@example.net>\r\nTo: mail@rsalehin24.me\r\nSubject: {NEWSLETTER_SUBJECT}\r\n\
         MIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=b\r\n\r\n\
         --b\r\nContent-Type: text/plain\r\n\r\nDecember: read more at https://example.net/more\r\n\
         --b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
         <meta http-equiv=\"refresh\" content=\"0;url=https://tracker.example/read\">\
         <h1 style=\"color:#15803d\">December</h1><p>Hello! <a href=\"https://example.net/more\">Read more</a></p>\
         <img src=\"https://tracker.example/pixel.png\" alt=\"pixel\" width=\"40\" height=\"40\">\
         <script>parent.document.title = 'script ran'</script>\r\n--b--\r\n"
    )
}

fn with_files() -> String {
    "From: Accounts <billing@example.com>\r\nTo: mail@rsalehin24.me\r\nSubject: Invoice 2026-11\r\n\
     MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n\
     --m\r\nContent-Type: text/plain\r\n\r\nYour invoice and the usage chart are attached.\r\n\
     --m\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"invoice-2026-11.pdf\"\r\n\r\n\
     %PDF-1.4 synthetic\r\n\
     --m\r\nContent-Type: text/csv\r\nContent-Disposition: attachment; filename=\"usage.csv\"\r\n\r\n\
     day,messages\r\n1,12\r\n--m--\r\n"
        .to_owned()
}

fn conversation() -> (String, String) {
    let question =
        "From: Bob Kim <bob@example.org>\r\nTo: mail@rsalehin24.me\r\nSubject: Launch plan\r\n\
        Message-ID: <plan@example.org>\r\n\r\nCan we launch on Monday?\r\n"
            .to_owned();
    let answer = "From: mail@rsalehin24.me\r\nTo: Bob Kim <bob@example.org>\r\nSubject: Re: Launch plan\r\n\
        Message-ID: <answer@rsalehin24.me>\r\nIn-Reply-To: <plan@example.org>\r\nReferences: <plan@example.org>\r\n\r\n\
        Monday works.\r\n\r\n> Can we launch on Monday?\r\n"
        .to_owned();
    (question, answer)
}

fn draft() -> String {
    "From: mail@rsalehin24.me\r\nTo: ann@example.net\r\nBcc: records@example.com\r\nSubject: Quarterly notes\r\n\r\n\
     First thoughts on the quarter.\r\n"
        .to_owned()
}

/// Puts the mail in place and indexes it, so the first list shows everything.
pub fn seed(store: &Arc<Mutex<Store>>, now: i64) {
    {
        let mut store = store.lock().expect("store");
        let account = store
            .find_account(&Address::parse("mail@rsalehin24.me").expect("address"))
            .expect("read")
            .expect("the fixture's mail@ mailbox");
        let folder = |name: &str| {
            store
                .folder_id(account, name)
                .expect("read")
                .expect("folder")
        };
        let (inbox, sent, drafts) = (folder("INBOX"), folder("Sent"), folder("Drafts"));
        let mut deliver = |folder: FolderId, (bytes, age, flags): (String, i64, Flags)| -> i64 {
            let uid = store
                .deliver(
                    folder,
                    NewMessage {
                        bytes: bytes.as_bytes(),
                        internal_date: now - age,
                        flags,
                    },
                )
                .expect("deliver");
            store
                .message_id(folder, uid)
                .expect("read")
                .expect("message")
        };
        for (index, sender) in (0..FILLERS).zip(SENDERS.iter().cycle()) {
            let message = plain(
                *sender,
                &format!("Weekly report {}", FILLERS - index),
                "Numbers for the week.",
            );
            deliver(inbox, (message, (index + 30) * 6 * HOUR, Flags::SEEN));
        }
        let (question, answer) = conversation();
        deliver(inbox, (question, 26 * HOUR, Flags::SEEN));
        deliver(sent, (answer, 25 * HOUR, Flags::SEEN));
        let invoice = deliver(inbox, (with_files(), 5 * HOUR, Flags::default()));
        let lunch = deliver(
            inbox,
            (
                plain(
                    SENDERS[0],
                    "Lunch on Friday?",
                    "Are you free for lunch on Friday?\nThe usual place.",
                ),
                2 * HOUR,
                Flags::FLAGGED,
            ),
        );
        deliver(inbox, (newsletter(), HOUR, Flags::default()));
        deliver(drafts, (draft(), 3 * HOUR, Flags::SEEN.with(Flags::DRAFT)));
        let label = store.create_label(account, "Clients").expect("label");
        for message in [invoice, lunch] {
            store
                .set_label((account, label), message, true)
                .expect("label on");
        }
    }
    mailadmin_web::mail_index::index_pending(store, FILLERS * 2).expect("index");
}
