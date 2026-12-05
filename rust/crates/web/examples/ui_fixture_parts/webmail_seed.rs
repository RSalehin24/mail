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

/// A well-made HTML message: table layout and CSS, an embedded (`cid:`) logo, an inline `data:`
/// badge, and a real public picture on the internet that stays off until the reader shows
/// images (the browser checks run without a network, so there it never loads).
pub const PRODUCT_SUBJECT: &str = "Product update: December";
const LOGO_SVG: &str = "PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSIxMjAiIGhlaWdodD0iNDAiIHZpZXdCb3g9IjAgMCAxMjAgNDAiPjxyZWN0IHdpZHRoPSIxMjAiIGhlaWdodD0iNDAiIHJ4PSI4IiBmaWxsPSIjMTU4MDNkIi8+PGNpcmNsZSBjeD0iMjAiIGN5PSIyMCIgcj0iOSIgZmlsbD0iI2JiZjdkMCIvPjx0ZXh0IHg9IjM4IiB5PSIyNyIgZm9udC1mYW1pbHk9IkFyaWFsLCBzYW5zLXNlcmlmIiBmb250LXNpemU9IjIwIiBmb250LXdlaWdodD0iNzAwIiBmaWxsPSIjZmZmZmZmIj5BQ01FPC90ZXh0Pjwvc3ZnPg==";
const BADGE_SVG: &str = "PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSI2MCIgaGVpZ2h0PSI2MCIgdmlld0JveD0iMCAwIDYwIDYwIj48Y2lyY2xlIGN4PSIzMCIgY3k9IjMwIiByPSIyOCIgZmlsbD0iI2MyNDEwYyIvPjxwYXRoIGQ9Ik0xNyAzMWw5IDkgMTctMTkiIHN0cm9rZT0iI2ZmZmZmZiIgc3Ryb2tlLXdpZHRoPSI2IiBmaWxsPSJub25lIiBzdHJva2UtbGluZWNhcD0icm91bmQiIHN0cm9rZS1saW5lam9pbj0icm91bmQiLz48L3N2Zz4=";

fn product_update() -> String {
    format!(
        "From: Acme Cloud <updates@acme.example>\r\nTo: mail@rsalehin24.me\r\nCc: team@rsalehin24.me\r\n\
         Reply-To: support@acme.example\r\nSubject: {PRODUCT_SUBJECT}\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/related; boundary=r\r\n\r\n\
         --r\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
         <table width=\"100%\" style=\"font-family:Arial,sans-serif;background:#f4f6f8;padding:16px\"><tr><td>\
         <table width=\"560\" align=\"center\" style=\"background:#ffffff;border-radius:8px;padding:24px\">\
         <tr><td><img src=\"cid:logo@acme.example\" alt=\"Acme\" width=\"120\" height=\"40\"></td></tr>\
         <tr><td><h2 style=\"color:#15803d;margin:16px 0 8px\">What is new in December</h2>\
         <p style=\"color:#333;line-height:1.5\">Faster backups, a new dashboard and <b>two</b> fixes.</p>\
         <p><img src=\"data:image/svg+xml;base64,{BADGE_SVG}\" alt=\"Badge\" width=\"60\" height=\"60\"></p>\
         <p><img src=\"https://upload.wikimedia.org/wikipedia/commons/thumb/4/47/PNG_transparency_demonstration_1.png/240px-PNG_transparency_demonstration_1.png\" alt=\"Remote photo\" width=\"240\" height=\"180\"></p>\
         <p><a href=\"https://acme.example/changelog\" style=\"background:#15803d;color:#fff;padding:8px 16px;border-radius:6px;text-decoration:none\">Read the changelog</a></p>\
         </td></tr></table></td></tr></table>\r\n\
         --r\r\nContent-Type: image/svg+xml\r\nContent-ID: <logo@acme.example>\r\nContent-Disposition: inline; filename=logo.svg\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n{LOGO_SVG}\r\n--r--\r\n"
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
        deliver(inbox, (product_update(), 30 * 60, Flags::default()));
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
