//! Writing mail in the webmail (R9 10.4, 11-PRODUCT 4a): new messages, replies and forwards,
//! sent through port 587's checks, rate and queue with a copy kept in Sent, and drafts kept
//! in Drafts. A reply carries `In-Reply-To` and `References`; a forward carries the original's
//! attachments. The user's quoting of the original is part of the text they send.

use mail_builder::MessageBuilder;
use mail_builder::headers::address::Address as Mailbox;
use mail_parser::MessageParser;
use mailadmin_core::Address;
use mailadmin_store::{AccountId, Flags, FolderId, NewMessage, Store};

use super::{Webmail, WebmailError, owned_message};
use mailadmin_net::largest_message;

use crate::http::now;
use crate::sign_in::random_token;

const SENT: &str = "\\Sent";
const DRAFTS: &str = "\\Drafts";

/// What the user wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Composed {
    /// `To` addresses.
    pub to: Vec<String>,
    /// `Cc` addresses.
    pub cc: Vec<String>,
    /// `Bcc` addresses: sent to, never shown to the others.
    pub bcc: Vec<String>,
    /// The subject line.
    pub subject: String,
    /// The plain-text body.
    pub text: String,
    /// The message (webmail id) this answers.
    pub in_reply_to: Option<i64>,
    /// The message (webmail id) whose attachments this forwards.
    pub forward: Option<i64>,
    /// The draft (webmail id) this replaces; it is removed once sent or saved again.
    pub draft: Option<i64>,
    /// Which of the replaced draft's attachments to keep (by their place in its list).
    pub draft_attachments: Vec<usize>,
    /// New attachments: uploads (ids) of this account, removed once sent or saved.
    pub attachments: Vec<i64>,
}

/// One attachment taken over from a forwarded message.
struct Attached {
    name: String,
    content_type: String,
    bytes: Vec<u8>,
}

/// Headers and attachments taken from the messages a composed one refers to.
#[derive(Default)]
struct Context {
    /// The user's display name, shown with their address in `From`.
    from_name: String,
    in_reply_to: Option<String>,
    references: Vec<String>,
    attachments: Vec<Attached>,
}

/// One message ready to be written out, with and without its `Bcc`.
struct Prepared<'a> {
    from: &'a str,
    composed: &'a Composed,
    context: &'a Context,
    message_id: String,
    date: i64,
}

impl Webmail {
    /// Sends what the user wrote and keeps a copy in Sent; returns the copy's id (`None` when
    /// the account has no Sent folder). A replaced draft is removed, an answered message
    /// marked so.
    pub fn send(
        &self,
        account: AccountId,
        composed: &Composed,
    ) -> Result<Option<i64>, WebmailError> {
        let recipients = recipients(composed)?;
        if recipients.is_empty() {
            return Err(WebmailError::NotSent("no_recipients"));
        }
        let (sender, context) = self.context(account, composed)?;
        let prepared = self.prepare(&sender, composed, &context)?;
        self.submission
            .submit(&sender, &recipients, &prepared.write(false)?)
            .map_err(|reply| WebmailError::NotSent(not_sent(reply.code())))?;
        // The same message (same Date and Message-ID) with its Bcc line, as mail clients keep.
        let copy = prepared.write(true)?;
        let mut store = self.lock()?;
        let sent = keep(&mut store, account, (SENT, &copy), Flags::SEEN)?;
        if let Some(original) = composed.in_reply_to {
            mark_answered(&mut store, account, original)?;
        }
        if let Some(draft) = composed.draft {
            remove_draft(&mut store, account, draft)?;
        }
        store.remove_uploads(account, &composed.attachments)?;
        drop(store);
        self.announce();
        Ok(sent)
    }

    /// Keeps what the user wrote in Drafts; returns the draft's id.
    pub fn save_draft(&self, account: AccountId, composed: &Composed) -> Result<i64, WebmailError> {
        recipients(composed)?;
        let (sender, context) = self.context(account, composed)?;
        let bytes = self.prepare(&sender, composed, &context)?.write(true)?;
        // A draft is held to the size a sent message may have, as IMAP APPEND is.
        if bytes.len() > largest_message() {
            return Err(WebmailError::NotSent("message_too_big"));
        }
        let mut store = self.lock()?;
        let draft = keep(
            &mut store,
            account,
            (DRAFTS, &bytes),
            Flags::SEEN.with(Flags::DRAFT),
        )?
        .ok_or(WebmailError::NotFound)?;
        if let Some(replaced) = composed.draft {
            remove_draft(&mut store, account, replaced)?;
        }
        store.remove_uploads(account, &composed.attachments)?;
        drop(store);
        self.announce();
        Ok(draft)
    }

    /// The account's address and what the referred-to messages give the new one.
    fn context(
        &self,
        account: AccountId,
        composed: &Composed,
    ) -> Result<(Address, Context), WebmailError> {
        let sender = Address::parse(&self.address(account)?).map_err(|_| WebmailError::Internal)?;
        let mut context = Context {
            from_name: self.lock()?.account_settings(account)?.0,
            ..Context::default()
        };
        // A saved reply keeps its thread when it is edited: its own headers name the original.
        if let (None, Some(draft)) = (composed.in_reply_to, composed.draft) {
            let (in_reply_to, references) = self.draft_thread(account, draft)?;
            context.in_reply_to = in_reply_to;
            context.references = references;
        }
        if let Some(original) = composed.in_reply_to {
            let bytes = self.read(account, original)?;
            let message = MessageParser::new()
                .parse(&bytes)
                .ok_or(WebmailError::Invalid("message"))?;
            if let Some(id) = message.message_id().filter(|id| usable_id(id)) {
                let earlier: Vec<String> = message
                    .references()
                    .map(|list| {
                        list.iter()
                            .filter(|id| usable_id(id))
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                context.references = trimmed_references(earlier, id);
                context.in_reply_to = Some(id.to_owned());
            }
        }
        if let Some(forwarded) = composed.forward {
            context.attachments = self.attachments_of(account, forwarded, None)?;
        }
        if let Some(draft) = composed
            .draft
            .filter(|_| !composed.draft_attachments.is_empty())
        {
            let kept = self.attachments_of(account, draft, Some(&composed.draft_attachments))?;
            context.attachments.extend(kept);
        }
        let mut held: usize = context
            .attachments
            .iter()
            .map(|file| file.bytes.len())
            .sum();
        let store = self.lock()?;
        for id in once_each(&composed.attachments) {
            let upload = store.upload(account, id)?;
            // Refused before the message is built in memory: it could not be sent anyway.
            held = held.saturating_add(upload.bytes.len());
            if held > largest_message() {
                return Err(WebmailError::NotSent("message_too_big"));
            }
            context.attachments.push(Attached {
                name: upload.name,
                content_type: upload.content_type,
                bytes: upload.bytes,
            });
        }
        Ok((sender, context))
    }

    /// The `In-Reply-To` and `References` of one of the account's drafts (a saved reply).
    fn draft_thread(
        &self,
        account: AccountId,
        draft: i64,
    ) -> Result<(Option<String>, Vec<String>), WebmailError> {
        // A `draft` that is not the account's is ignored here as when it is removed.
        let bytes = match self.read(account, draft) {
            Err(WebmailError::NotFound) => return Ok((None, Vec::new())),
            other => other?,
        };
        let Some(message) = MessageParser::new().parse(&bytes) else {
            return Ok((None, Vec::new()));
        };
        let ids = |list: Option<mail_parser::TextList<'_>>| -> Vec<String> {
            list.map(|list| {
                list.iter()
                    .filter(|id| usable_id(id))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
        };
        let in_reply_to = ids(message.in_reply_to()).into_iter().next();
        let references = if in_reply_to.is_some() {
            ids(message.references())
                .into_iter()
                .take(MOST_REFERENCES)
                .collect()
        } else {
            Vec::new()
        };
        Ok((in_reply_to, references))
    }

    /// The attachments of one of the account's messages: all, or those at `places`.
    fn attachments_of(
        &self,
        account: AccountId,
        id: i64,
        places: Option<&[usize]>,
    ) -> Result<Vec<Attached>, WebmailError> {
        let bytes = self.read(account, id)?;
        let message = MessageParser::new()
            .parse(&bytes)
            .ok_or(WebmailError::Invalid("message"))?;
        Ok(message
            .attachments()
            .enumerate()
            .filter(|(place, _)| places.is_none_or(|places| places.contains(place)))
            .map(|(_, part)| Attached {
                name: part.attachment_name().unwrap_or("attachment").to_owned(),
                content_type: forwarded_type(&super::content_type(&part)),
                bytes: part.decoded().into_owned(),
            })
            .collect())
    }

    fn prepare<'a>(
        &self,
        sender: &'a Address,
        composed: &'a Composed,
        context: &'a Context,
    ) -> Result<Prepared<'a>, WebmailError> {
        let unique = random_token().map_err(|_| WebmailError::Internal)?;
        Ok(Prepared {
            from: sender.as_str(),
            composed,
            context,
            message_id: format!("{}@{}", unique.expose(), self.hostname),
            date: now(),
        })
    }
}

impl Prepared<'_> {
    /// The message as sent (`with_bcc` false) or as kept for its writer (true).
    fn write(&self, with_bcc: bool) -> Result<Vec<u8>, WebmailError> {
        let composed = self.composed;
        let builder = MessageBuilder::new();
        let mut builder = if self.context.from_name.is_empty() {
            builder.from(self.from)
        } else {
            builder.from((self.context.from_name.as_str(), self.from))
        };
        builder = builder
            .subject(one_line(&composed.subject))
            .date(self.date)
            .message_id(self.message_id.as_str())
            .text_body(crlf_lines(&composed.text));
        for (list, field) in [
            (&composed.to, "To"),
            (&composed.cc, "Cc"),
            (&composed.bcc, "Bcc"),
        ] {
            if list.is_empty() || (field == "Bcc" && !with_bcc) {
                continue;
            }
            let addresses: Vec<Mailbox<'_>> = list
                .iter()
                .map(|address| Mailbox::from(address.trim()))
                .collect();
            builder = match field {
                "To" => builder.to(addresses),
                "Cc" => builder.cc(addresses),
                _ => builder.bcc(addresses),
            };
        }
        if let Some(id) = &self.context.in_reply_to {
            builder = builder
                .in_reply_to(id.as_str())
                .references(self.context.references.clone());
        }
        for attached in &self.context.attachments {
            builder = builder.attachment(
                attached.content_type.as_str(),
                attached.name.as_str(),
                attached.bytes.as_slice(),
            );
        }
        builder.write_to_vec().map_err(|_| WebmailError::Internal)
    }
}

/// The longest message id taken over from an original (RFC 5322 lines stay under 998).
const LONGEST_ID: usize = 250;
/// References kept in a reply: the first and the latest (RFC 5322 3.6.4 allows trimming).
const MOST_REFERENCES: usize = 10;

fn usable_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= LONGEST_ID
}

/// The original's references and its own id, trimmed to the first and the latest ones.
fn trimmed_references(mut earlier: Vec<String>, id: &str) -> Vec<String> {
    earlier.push(id.to_owned());
    if earlier.len() > MOST_REFERENCES {
        let latest = earlier.split_off(earlier.len() - (MOST_REFERENCES - 1));
        earlier.truncate(1);
        earlier.extend(latest);
    }
    earlier
}

/// Text with every line ending CR LF: a lone CR or LF becomes a line break (a bare CR could
/// end the data early at the relay).
fn crlf_lines(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r\n")
}

/// The media type a forwarded attachment is sent with: well-formed types as they were, and
/// opaque bytes for anything else, or for a mail message (which may not be base64-encoded,
/// as attachments are here).
fn forwarded_type(content_type: &str) -> String {
    match super::upload_type(content_type) {
        Ok(kind) if !kind.starts_with("message/") => kind,
        _ => "application/octet-stream".to_owned(),
    }
}

/// Each id once, in the order first given.
fn once_each(ids: &[i64]) -> Vec<i64> {
    let mut seen = Vec::new();
    for &id in ids {
        if !seen.contains(&id) {
            seen.push(id);
        }
    }
    seen
}

/// Every recipient once, each a valid address.
fn recipients(composed: &Composed) -> Result<Vec<String>, WebmailError> {
    let mut all: Vec<String> = Vec::new();
    for address in composed.to.iter().chain(&composed.cc).chain(&composed.bcc) {
        let address = Address::parse(address.trim())
            .map_err(|_| WebmailError::Invalid("recipient"))?
            .as_str()
            .to_owned();
        if !all.contains(&address) {
            all.push(address);
        }
    }
    Ok(all)
}

/// A subject on one line: control characters (a line break could start a new header field)
/// become spaces.
fn one_line(subject: &str) -> String {
    subject
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

/// Puts `bytes` into the account's folder of `special` use; `None` when it has none.
fn keep(
    store: &mut Store,
    account: AccountId,
    (special, bytes): (&str, &[u8]),
    flags: Flags,
) -> Result<Option<i64>, WebmailError> {
    let Some(folder) = special_folder(store, account, special)? else {
        return Ok(None);
    };
    let uid = store.deliver(
        folder,
        NewMessage {
            bytes,
            internal_date: now(),
            flags,
        },
    )?;
    Ok(store.message_id(folder, uid)?)
}

fn special_folder(
    store: &Store,
    account: AccountId,
    special: &str,
) -> Result<Option<FolderId>, WebmailError> {
    Ok(store
        .folders(account)?
        .into_iter()
        .find(|folder| folder.special_use.as_deref() == Some(special))
        .map(|folder| folder.id))
}

fn mark_answered(store: &mut Store, account: AccountId, id: i64) -> Result<(), WebmailError> {
    // The original may have been deleted meanwhile; the reply is sent all the same.
    let Ok((folder, uid)) = owned_message(store, account, id) else {
        return Ok(());
    };
    if let Some(message) = store.message(folder, uid)? {
        store.set_flags(folder, uid, message.flags.with(Flags::ANSWERED))?;
    }
    Ok(())
}

/// Removes a draft the user replaced; only a message in their Drafts folder counts.
fn remove_draft(store: &mut Store, account: AccountId, id: i64) -> Result<(), WebmailError> {
    let Ok((folder, uid)) = owned_message(store, account, id) else {
        return Ok(());
    };
    if special_folder(store, account, DRAFTS)? == Some(folder) {
        store.remove(folder, uid)?;
    }
    Ok(())
}

/// The refusal code the UI shows for a submission reply.
fn not_sent(code: u16) -> &'static str {
    match code {
        450 => "sending_limit",
        452 => "too_many_recipients",
        550 | 553 => "recipient_refused",
        552 => "message_too_big",
        _ => "try_later",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipients_are_checked_and_named_once() {
        let composed = Composed {
            to: vec!["a@example.org".to_owned(), " b@example.org ".to_owned()],
            cc: vec!["a@example.org".to_owned()],
            bcc: vec!["c@example.org".to_owned()],
            ..Composed::default()
        };
        assert_eq!(
            recipients(&composed),
            Ok(vec![
                "a@example.org".to_owned(),
                "b@example.org".to_owned(),
                "c@example.org".to_owned()
            ])
        );
        let injected = Composed {
            to: vec!["a@example.org\r\nBcc: x@example.org".to_owned()],
            ..Composed::default()
        };
        assert_eq!(
            recipients(&injected),
            Err(WebmailError::Invalid("recipient"))
        );
    }

    #[test]
    fn line_endings_references_and_forwarded_types_are_made_safe() {
        assert_eq!(crlf_lines("a\rb\nc\r\nd"), "a\r\nb\r\nc\r\nd");
        let earlier: Vec<String> = (0..20).map(|n| format!("<{n}@x>")).collect();
        let kept = trimmed_references(earlier, "<id@x>");
        assert_eq!(kept.len(), MOST_REFERENCES);
        assert_eq!(kept.first().map(String::as_str), Some("<0@x>"));
        assert_eq!(kept.last().map(String::as_str), Some("<id@x>"));
        assert_eq!(kept.get(1).map(String::as_str), Some("<12@x>"));
        assert!(!usable_id(&"x".repeat(LONGEST_ID + 1)));
        assert_eq!(forwarded_type("image/png"), "image/png");
        for odd in [
            "application/x\"evil",
            "x\rbcc: e@x",
            "message/rfc822",
            "applicétion/x",
        ] {
            assert_eq!(forwarded_type(odd), "application/octet-stream", "{odd}");
        }
    }

    #[test]
    fn an_id_counts_once() {
        assert_eq!(once_each(&[3, 1, 3, 3, 2, 1]), [3, 1, 2]);
    }

    #[test]
    fn a_subject_stays_on_one_line() {
        assert_eq!(
            one_line("Hi\r\nBcc: x@example.org"),
            "Hi  Bcc: x@example.org"
        );
    }
}
