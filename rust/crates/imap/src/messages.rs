//! Commands about messages: `APPEND`, `STORE`, `COPY`, `MOVE`, `EXPUNGE`, `SEARCH`, `CHECK`,
//! `CLOSE` and `UNSELECT`, and the dispatch of every command of a signed-in client.

use std::num::NonZeroU32;

use imap_types::command::CommandBody;
use imap_types::core::{Charset, Tag, Vec1};
use imap_types::datetime::DateTime;
use imap_types::extensions::binary::LiteralOrLiteral8;
use imap_types::extensions::uidplus::{UidElement, UidSet};
use imap_types::flag::{Flag, StoreResponse, StoreType};
use imap_types::mailbox::Mailbox;
use imap_types::response::{Code, Data};
use imap_types::search::SearchKey;
use imap_types::sequence::SequenceSet;
use mailadmin_store::{NewMessage, StoreError, Uid};

use crate::flags::Marks;
use crate::mailboxes::{Listing, find};
use crate::respond::{bad, data, no, no_with, note, ok, ok_with};
use crate::search::{self, Candidate};
use crate::session::{Context, LARGEST_MESSAGE, Outcome, Session, State, code};
use crate::view::{Picked, flags_response};

struct Appended {
    flags: Vec<Flag<'static>>,
    date: Option<DateTime>,
    message: LiteralOrLiteral8<'static>,
}

struct Change {
    set: SequenceSet,
    kind: StoreType,
    response: StoreResponse,
    flags: Vec<Flag<'static>>,
    by_uid: bool,
}

/// Whether messages are copied or moved.
#[derive(Clone, Copy)]
enum Transfer {
    Copy,
    Move,
}

fn uid_set(uids: &[Uid]) -> Option<UidSet> {
    let elements: Vec<UidElement> = uids
        .iter()
        .filter_map(|uid| NonZeroU32::new(uid.0).map(UidElement::Single))
        .collect();
    Vec1::try_from(elements).ok().map(UidSet)
}

impl Session {
    pub(crate) fn authenticated_command(
        &mut self,
        tag: &Tag<'static>,
        body: CommandBody<'static>,
        context: &mut Context<'_>,
    ) -> Outcome {
        match body {
            CommandBody::List {
                reference,
                mailbox_wildcard,
            } => self.list(tag, (&reference, &mailbox_wildcard, Listing::All), context),
            CommandBody::Lsub {
                reference,
                mailbox_wildcard,
            } => self.list(
                tag,
                (&reference, &mailbox_wildcard, Listing::Subscribed),
                context,
            ),
            CommandBody::Status {
                mailbox,
                item_names,
            } => self.status(tag, (mailbox, &item_names), context),
            CommandBody::Select { mailbox } => self.select(tag, (&mailbox, false), context),
            CommandBody::Examine { mailbox } => self.select(tag, (&mailbox, true), context),
            CommandBody::Create { mailbox } => self.create(tag, &mailbox, context),
            CommandBody::Delete { mailbox } => self.delete(tag, &mailbox, context),
            CommandBody::Rename { from, to } => self.rename(tag, (&from, &to), context),
            CommandBody::Subscribe { mailbox } => self.subscribe(tag, (&mailbox, true), context),
            CommandBody::Unsubscribe { mailbox } => self.subscribe(tag, (&mailbox, false), context),
            CommandBody::Namespace => Ok(Self::namespace(tag)),
            CommandBody::Enable { .. } => Ok(vec![
                // Nothing that needs enabling is offered.
                data(Data::Enabled {
                    capabilities: Vec::new(),
                }),
                ok(tag, "enable"),
            ]),
            CommandBody::Append {
                mailbox,
                flags,
                date,
                message,
            } => {
                let appended = Appended {
                    flags,
                    date,
                    message,
                };
                self.append(tag, (&mailbox, appended), context)
            }
            body => self.selected_command(tag, body, context),
        }
    }

    fn selected_command(
        &mut self,
        tag: &Tag<'static>,
        body: CommandBody<'static>,
        context: &mut Context<'_>,
    ) -> Outcome {
        if !matches!(self.state, State::Selected(..)) {
            return Self::not_selected(tag);
        }
        match body {
            CommandBody::Check => {
                let mut responses = self.changes(context.store)?;
                responses.push(ok(tag, "checked"));
                Ok(responses)
            }
            CommandBody::Close => self.leave(tag, true, context),
            CommandBody::Unselect => self.leave(tag, false, context),
            CommandBody::Expunge => self.expunge(tag, None, context),
            CommandBody::ExpungeUid { sequence_set } => {
                self.expunge(tag, Some(&sequence_set), context)
            }
            CommandBody::Search {
                charset,
                criteria,
                uid,
            } => self.search(tag, (charset, criteria.as_ref(), uid), context),
            CommandBody::Store {
                sequence_set,
                kind,
                response,
                flags,
                uid,
            } => {
                let change = Change {
                    set: sequence_set,
                    kind,
                    response,
                    flags,
                    by_uid: uid,
                };
                self.store_flags(tag, change, context)
            }
            CommandBody::Copy {
                sequence_set,
                mailbox,
                uid,
            } => self.transfer(
                tag,
                (&sequence_set, uid, Transfer::Copy),
                (&mailbox, context),
            ),
            CommandBody::Move {
                sequence_set,
                mailbox,
                uid,
            } => self.transfer(
                tag,
                (&sequence_set, uid, Transfer::Move),
                (&mailbox, context),
            ),
            _ => Ok(vec![bad(tag, "command not supported")]),
        }
    }

    fn append(
        &mut self,
        tag: &Tag<'static>,
        (target, appended): (&Mailbox<'_>, Appended),
        context: &mut Context<'_>,
    ) -> Outcome {
        let account = self.account(tag)?;
        let folder = match find(context, account.id, target) {
            Ok(folder) => folder,
            Err(StoreError::NotFound) => {
                return Ok(vec![no_with(tag, Code::TryCreate, "no such mailbox")]);
            }
            Err(error) => return Err(error),
        };
        let bytes: &[u8] = match &appended.message {
            LiteralOrLiteral8::Literal(literal) => literal.as_ref(),
            LiteralOrLiteral8::Literal8(_) => return Ok(vec![bad(tag, "BINARY is not supported")]),
        };
        if bytes.len() > LARGEST_MESSAGE {
            return Ok(vec![no_with(tag, Code::TooBig, "message too large")]);
        }
        if bytes.is_empty() {
            return Ok(vec![no(tag, "empty message")]);
        }
        let Some(marks) = Marks::from_wire(&appended.flags) else {
            return Ok(vec![no(tag, "unsupported flag")]);
        };
        let message = NewMessage {
            bytes,
            internal_date: appended
                .date
                .map_or(context.now, |date| date.as_ref().timestamp()),
            flags: marks.flags,
        };
        let uid = context.store.deliver(folder.id, message)?;
        if !marks.keywords.is_empty() {
            context
                .store
                .set_keywords(folder.id, uid, &marks.keywords)?;
        }
        let mut responses = self.changes(context.store)?;
        responses.push(
            match (NonZeroU32::new(folder.uidvalidity), NonZeroU32::new(uid.0)) {
                (Some(uid_validity), Some(uid)) => {
                    ok_with(tag, Code::AppendUid { uid_validity, uid }, "appended")
                }
                _ => ok(tag, "appended"),
            },
        );
        Ok(responses)
    }

    /// `CLOSE` (which expunges silently) and `UNSELECT` (which does not).
    fn leave(&mut self, tag: &Tag<'static>, expunge: bool, context: &mut Context<'_>) -> Outcome {
        let account = self.account(tag)?;
        if let State::Selected(_, view) = &self.state
            && expunge
            && !view.read_only
        {
            context.store.expunge(view.folder, None)?;
        }
        self.state = State::Authenticated(account);
        Ok(vec![ok(tag, "closed")])
    }

    fn expunge(
        &mut self,
        tag: &Tag<'static>,
        only: Option<&SequenceSet>,
        context: &mut Context<'_>,
    ) -> Outcome {
        let State::Selected(_, view) = &mut self.state else {
            return Self::not_selected(tag);
        };
        if view.read_only {
            return Ok(vec![no(tag, "the mailbox is read-only")]);
        }
        let only: Option<Vec<Uid>> = only.map(|set| {
            view.pick(set, true)
                .into_iter()
                .map(|picked| picked.uid)
                .collect()
        });
        context.store.expunge(view.folder, only.as_deref())?;
        let mut responses = view.refresh(context.store, true)?;
        responses.push(ok(tag, "expunged"));
        Ok(responses)
    }

    fn search(
        &mut self,
        tag: &Tag<'static>,
        (charset, keys, by_uid): (Option<Charset<'static>>, &[SearchKey<'static>], bool),
        context: &mut Context<'_>,
    ) -> Outcome {
        if let Some(charset) = &charset {
            let name = format!("{charset:?}").to_ascii_uppercase();
            if !name.contains("UTF-8") && !name.contains("US-ASCII") {
                let bad_charset = Code::BadCharset {
                    allowed: Vec::new(),
                };
                return Ok(vec![no_with(tag, bad_charset, "use UTF-8 or US-ASCII")]);
            }
        }
        let State::Selected(_, view) = &mut self.state else {
            return Self::not_selected(tag);
        };
        let mut responses = view.refresh(context.store, false)?;
        let stored = context.store.messages(view.folder)?;
        let largest_uid = view.known.last().map_or(0, |last| last.uid.0);
        let largest_sequence = view.count();
        let mut found = Vec::new();
        for (picked, known) in view.numbered() {
            let Ok(at) = stored.binary_search_by_key(&picked.uid, |message| message.uid) else {
                continue;
            };
            let Some(message) = stored.get(at) else {
                continue;
            };
            let raw = || context.store.read(view.folder, picked.uid).ok();
            let candidate = Candidate {
                sequence: picked.sequence.get(),
                largest_sequence,
                largest_uid,
                stored: message,
                marks: &known.marks,
                raw: &raw,
            };
            if keys.iter().all(|key| search::matches(key, &candidate)) {
                let number = if by_uid {
                    NonZeroU32::new(picked.uid.0)
                } else {
                    Some(picked.sequence)
                };
                found.extend(number);
            }
        }
        responses.push(data(Data::Search(found)));
        responses.push(ok(tag, "searched"));
        Ok(responses)
    }

    fn store_flags(
        &mut self,
        tag: &Tag<'static>,
        change: Change,
        context: &mut Context<'_>,
    ) -> Outcome {
        let State::Selected(_, view) = &mut self.state else {
            return Self::not_selected(tag);
        };
        if view.read_only {
            return Ok(vec![no(tag, "the mailbox is read-only")]);
        }
        let Some(given) = Marks::from_wire(&change.flags) else {
            return Ok(vec![no(tag, "unsupported flag")]);
        };
        let mut responses = view.refresh(context.store, false)?;
        for picked in view.pick(&change.set, change.by_uid) {
            let Some(old) = view.marks(picked).cloned() else {
                continue;
            };
            let new = match change.kind {
                StoreType::Replace => Some(given.clone()),
                StoreType::Add => old.with(&given),
                StoreType::Remove => Some(old.without(&given)),
            };
            let Some(new) = new else {
                return Ok(vec![no(tag, "too many keywords")]);
            };
            if !write_marks(context, view.folder, (picked.uid, &new))? {
                continue;
            }
            view.set_marks(picked, new.clone());
            responses.extend(view.announce(&new.keywords));
            if matches!(change.response, StoreResponse::Answer) {
                responses.extend(flags_response(picked.sequence, picked.uid, &new));
            }
        }
        responses.push(ok(tag, "stored"));
        Ok(responses)
    }

    fn transfer(
        &mut self,
        tag: &Tag<'static>,
        (set, by_uid, transfer): (&SequenceSet, bool, Transfer),
        (target, context): (&Mailbox<'_>, &mut Context<'_>),
    ) -> Outcome {
        let account = self.account(tag)?;
        let destination = match find(context, account.id, target) {
            Ok(folder) => folder,
            Err(StoreError::NotFound) => {
                return Ok(vec![no_with(tag, Code::TryCreate, "no such mailbox")]);
            }
            Err(error) => return Err(error),
        };
        let State::Selected(_, view) = &mut self.state else {
            return Self::not_selected(tag);
        };
        if matches!(transfer, Transfer::Move) && view.read_only {
            return Ok(vec![no(tag, "the mailbox is read-only")]);
        }
        let picked: Vec<Picked> = view.pick(set, by_uid);
        let uids: Vec<Uid> = picked.iter().map(|picked| picked.uid).collect();
        if uids.is_empty() {
            return Ok(vec![ok(tag, "nothing to do")]);
        }
        let new = match transfer {
            Transfer::Copy => context
                .store
                .copy_messages(view.folder, &uids, destination.id),
            Transfer::Move => context
                .store
                .move_messages(view.folder, &uids, destination.id),
        };
        let new = match new {
            Ok(new) => new,
            // Someone else removed one of them; nothing was done.
            Err(StoreError::NotFound) => {
                return Ok(vec![no_with(tag, code("EXPUNGEISSUED"), "try again")]);
            }
            Err(error) => return Err(error),
        };
        let copied = NonZeroU32::new(destination.uidvalidity)
            .zip(uid_set(&uids))
            .zip(uid_set(&new))
            .map(|((uid_validity, source), destination)| Code::CopyUid {
                uid_validity,
                source,
                destination,
            });
        let mut responses = Vec::new();
        match transfer {
            Transfer::Copy => {
                responses.extend(view.refresh(context.store, true)?);
                responses.push(match copied {
                    Some(code) => ok_with(tag, code, "copied"),
                    None => ok(tag, "copied"),
                });
            }
            Transfer::Move => {
                // RFC 6851 4.3: the new UIDs come before the expunges.
                responses.extend(copied.map(|code| note(code, "moving")));
                responses.extend(view.refresh(context.store, true)?);
                responses.push(ok(tag, "moved"));
            }
        }
        Ok(responses)
    }
}

/// Writes flags and keywords; false if the message has been removed meanwhile.
fn write_marks(
    context: &mut Context<'_>,
    folder: mailadmin_store::FolderId,
    (uid, marks): (Uid, &Marks),
) -> Result<bool, StoreError> {
    let written = context
        .store
        .set_flags(folder, uid, marks.flags)
        .and_then(|()| context.store.set_keywords(folder, uid, &marks.keywords));
    match written {
        Ok(()) => Ok(true),
        Err(StoreError::NotFound) => Ok(false),
        Err(error) => Err(error),
    }
}
