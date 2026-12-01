//! Commands about messages: `APPEND`, `STORE`, `COPY`, `MOVE`, `EXPUNGE`, `SEARCH`, `CHECK`,
//! `CLOSE` and `UNSELECT`, and the dispatch of every command of a signed-in client.

use mailadmin_store::{NewMessage, StoreError, Uid};

use crate::command::{Bytes, CommandBody, Flag, SearchKey, StoreKind, Tag};
use crate::flags::Marks;
use crate::jobs::{Job, Work};
use crate::mailboxes::{Listing, find};
use crate::respond::{bad, no, no_with, note, ok, ok_with};
use crate::response;
use crate::search;
use crate::sequence::SequenceSet;
use crate::session::{Action, Context, LARGEST_MESSAGE, Outcome, Session, State, failed};
use crate::view::{Picked, flags_response};

struct Appended {
    flags: Vec<Flag>,
    date: Option<i64>,
    message: Bytes,
}

struct Change {
    set: SequenceSet,
    kind: StoreKind,
    silent: bool,
    flags: Vec<Flag>,
    by_uid: bool,
}

/// Whether messages are copied or moved.
#[derive(Clone, Copy)]
enum Transfer {
    Copy,
    Move,
}

/// `1,2,5`: the UIDs of a `COPYUID` code.
fn uid_set(uids: &[Uid]) -> String {
    let numbers: Vec<String> = uids.iter().map(|uid| uid.0.to_string()).collect();
    numbers.join(",")
}

impl Session {
    pub(crate) fn authenticated_command(
        &mut self,
        tag: &Tag,
        body: CommandBody,
        context: &mut Context<'_>,
    ) -> Outcome {
        match body {
            CommandBody::List { reference, pattern } => {
                self.list(tag, (&reference, &pattern, Listing::All), context)
            }
            CommandBody::Lsub { reference, pattern } => {
                self.list(tag, (&reference, &pattern, Listing::Subscribed), context)
            }
            CommandBody::Status { mailbox, items } => self.status(tag, (&mailbox, &items), context),
            CommandBody::Select(mailbox) => self.select(tag, (&mailbox, false), context),
            CommandBody::Examine(mailbox) => self.select(tag, (&mailbox, true), context),
            CommandBody::Create(mailbox) => self.create(tag, &mailbox, context),
            CommandBody::Delete(mailbox) => self.delete(tag, &mailbox, context),
            CommandBody::Rename { from, to } => self.rename(tag, (&from, &to), context),
            CommandBody::Subscribe(mailbox) => self.subscribe(tag, (&mailbox, true), context),
            CommandBody::Unsubscribe(mailbox) => self.subscribe(tag, (&mailbox, false), context),
            CommandBody::Namespace => Ok(Self::namespace(tag)),
            // Nothing that needs enabling is offered.
            CommandBody::Enable => Ok(vec![response::enabled(), ok(tag, "enable")]),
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
        tag: &Tag,
        body: CommandBody,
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
            CommandBody::UidExpunge(set) => self.expunge(tag, Some(&set), context),
            CommandBody::Store {
                set,
                kind,
                silent,
                flags,
                uid,
            } => {
                let change = Change {
                    set,
                    kind,
                    silent,
                    flags,
                    by_uid: uid,
                };
                self.store_flags(tag, change, context)
            }
            CommandBody::Copy { set, mailbox, uid } => {
                self.transfer(tag, (&set, uid, Transfer::Copy), (&mailbox, context))
            }
            CommandBody::Move { set, mailbox, uid } => {
                self.transfer(tag, (&set, uid, Transfer::Move), (&mailbox, context))
            }
            _ => Ok(vec![bad(tag, "command not supported")]),
        }
    }

    fn append(
        &mut self,
        tag: &Tag,
        (target, appended): (&[u8], Appended),
        context: &mut Context<'_>,
    ) -> Outcome {
        let account = self.account(tag)?;
        let folder = match find(context, account.id, target) {
            Ok(folder) => folder,
            Err(StoreError::NotFound) => {
                return Ok(vec![no_with(tag, "TRYCREATE", "no such mailbox")]);
            }
            Err(error) => return Err(error),
        };
        let bytes: &[u8] = &appended.message;
        if bytes.len() > LARGEST_MESSAGE {
            return Ok(vec![no_with(tag, "TOOBIG", "message too large")]);
        }
        if bytes.is_empty() {
            return Ok(vec![no(tag, "empty message")]);
        }
        let Some(marks) = Marks::from_wire(&appended.flags) else {
            return Ok(vec![no(tag, "unsupported flag")]);
        };
        let message = NewMessage {
            bytes,
            internal_date: appended.date.unwrap_or(context.now),
            flags: marks.flags,
        };
        let uid = context.store.deliver(folder.id, message)?;
        self.changed = true;
        if !marks.keywords.is_empty() {
            context
                .store
                .set_keywords(folder.id, uid, &marks.keywords)?;
        }
        let mut responses = self.changes(context.store)?;
        let appended = format!("APPENDUID {} {}", folder.uidvalidity, uid.0);
        responses.push(ok_with(tag, &appended, "appended"));
        Ok(responses)
    }

    /// `CLOSE` (which expunges silently) and `UNSELECT` (which does not).
    fn leave(&mut self, tag: &Tag, expunge: bool, context: &mut Context<'_>) -> Outcome {
        let account = self.account(tag)?;
        if let State::Selected(_, view) = &self.state
            && expunge
            && !view.read_only
        {
            self.changed |= !context.store.expunge(view.folder, None)?.is_empty();
        }
        self.state = State::Authenticated(account);
        Ok(vec![ok(tag, "closed")])
    }

    fn expunge(
        &mut self,
        tag: &Tag,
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
        self.changed |= !context
            .store
            .expunge(view.folder, only.as_deref())?
            .is_empty();
        let mut responses = view.refresh(context.store, true)?;
        responses.push(ok(tag, "expunged"));
        Ok(responses)
    }

    fn store_flags(&mut self, tag: &Tag, change: Change, context: &mut Context<'_>) -> Outcome {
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
                StoreKind::Replace => Some(given.clone()),
                StoreKind::Add => old.with(&given),
                StoreKind::Remove => Some(old.without(&given)),
            };
            let Some(new) = new else {
                return Ok(vec![no(tag, "too many keywords")]);
            };
            if !write_marks(context, view.folder, (picked.uid, &new))? {
                continue;
            }
            self.changed = true;
            view.set_marks(picked, new.clone());
            responses.extend(view.announce(&new.keywords));
            if !change.silent {
                responses.push(flags_response(picked.sequence, picked.uid, &new));
            }
        }
        responses.push(ok(tag, "stored"));
        Ok(responses)
    }

    fn transfer(
        &mut self,
        tag: &Tag,
        (set, by_uid, transfer): (&SequenceSet, bool, Transfer),
        (target, context): (&[u8], &mut Context<'_>),
    ) -> Outcome {
        let account = self.account(tag)?;
        let destination = match find(context, account.id, target) {
            Ok(folder) => folder,
            Err(StoreError::NotFound) => {
                return Ok(vec![no_with(tag, "TRYCREATE", "no such mailbox")]);
            }
            Err(error) => return Err(error),
        };
        let State::Selected(_, view) = &mut self.state else {
            return Self::not_selected(tag);
        };
        if matches!(transfer, Transfer::Move) && view.read_only {
            return Ok(vec![no(tag, "the mailbox is read-only")]);
        }
        let mut picked: Vec<Picked> = view.pick(set, by_uid);
        if by_uid {
            // RFC 3501 6.4.8: a UID that is gone is ignored.
            let mut present = Vec::with_capacity(picked.len());
            for message in picked {
                if context.store.message(view.folder, message.uid)?.is_some() {
                    present.push(message);
                }
            }
            picked = present;
        }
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
                return Ok(vec![no_with(tag, "EXPUNGEISSUED", "try again")]);
            }
            Err(error) => return Err(error),
        };
        self.changed = true;
        let copied = format!(
            "COPYUID {} {} {}",
            destination.uidvalidity,
            uid_set(&uids),
            uid_set(&new)
        );
        let mut responses = Vec::new();
        match transfer {
            Transfer::Copy => {
                responses.extend(view.refresh(context.store, true)?);
                responses.push(ok_with(tag, &copied, "copied"));
            }
            Transfer::Move => {
                // RFC 6851 4.3: the new UIDs come before the expunges.
                responses.push(note(&copied, "moving"));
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

/// More search keys than this in one command are refused: each is work for every message.
const MOST_KEYS: usize = 100;

impl Session {
    /// `SEARCH`, done a piece at a time.
    pub(crate) fn search(
        &mut self,
        tag: &Tag,
        (charset, keys, by_uid): (Option<Bytes>, Vec<SearchKey>, bool),
        context: &mut Context<'_>,
    ) -> Action {
        let refused = |response| Action::Respond(vec![response]);
        let readable = |name: &Bytes| {
            name.eq_ignore_ascii_case(b"UTF-8") || name.eq_ignore_ascii_case(b"US-ASCII")
        };
        if charset.as_ref().is_some_and(|name| !readable(name)) {
            return refused(no_with(tag, "BADCHARSET", "use UTF-8 or US-ASCII"));
        }
        if keys.iter().map(search::count).sum::<usize>() > MOST_KEYS {
            return refused(bad(tag, "too many search keys"));
        }
        let State::Selected(_, view) = &mut self.state else {
            return refused(bad(tag, "select a mailbox first"));
        };
        let before = match view.refresh(context.store, false) {
            Ok(before) => before,
            Err(error) => return refused(failed(tag, &error)),
        };
        Action::Stream(Job {
            tag: tag.clone(),
            waiting: view.numbered().map(|(picked, _)| picked).collect(),
            work: Work::Search {
                keys,
                by_uid,
                found: Vec::new(),
            },
            before,
            finished: false,
        })
    }
}
