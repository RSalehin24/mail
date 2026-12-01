//! Commands about mailboxes as a whole: `LIST`, `LSUB`, `STATUS`, `SELECT`, `EXAMINE`,
//! `CREATE`, `DELETE`, `RENAME`, `SUBSCRIBE` and `NAMESPACE`.

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use imap_types::core::{Atom, QuotedChar, Tag};
use imap_types::extensions::namespace::Namespace;
use imap_types::flag::{FlagNameAttribute, FlagPerm};
use imap_types::mailbox::{ListMailbox, Mailbox};
use imap_types::response::{Code, Data, Response};
use imap_types::status::{StatusDataItem, StatusDataItemName};
use mailadmin_store::{AccountId, Flags, Folder, StoreError};

use crate::names::{DELIMITER, mailbox, matches, name_of, pattern};
use crate::respond::{data, no, no_with, note, ok, ok_with};
use crate::session::{Account, Context, Outcome, Session, State, code};
use crate::view::View;

/// A client cannot make more folders than this.
const MOST_FOLDERS: usize = 500;

fn delimiter() -> Option<QuotedChar> {
    QuotedChar::try_from(DELIMITER).ok()
}

/// A folder of the account by the name the client gave.
pub(crate) fn find(
    context: &Context<'_>,
    account: AccountId,
    target: &Mailbox<'_>,
) -> Result<Folder, StoreError> {
    let name = name_of(target).ok_or(StoreError::NotFound)?;
    context
        .store
        .folders(account)?
        .into_iter()
        .find(|folder| folder.name == name)
        .ok_or(StoreError::NotFound)
}

/// What `LIST` knows about one name.
#[derive(Default)]
struct Entry {
    folder: Option<Folder>,
    has_children: bool,
}

/// Every name there is: the folders, and the levels above them that are not folders.
fn hierarchy(folders: Vec<Folder>) -> BTreeMap<String, Entry> {
    let mut entries: BTreeMap<String, Entry> = BTreeMap::new();
    for folder in folders {
        let mut name = folder.name.clone();
        while let Some((parent, _)) = name.rsplit_once(DELIMITER) {
            name = parent.to_owned();
            entries.entry(name.clone()).or_default().has_children = true;
        }
        let name = folder.name.clone();
        entries.entry(name).or_default().folder = Some(folder);
    }
    entries
}

fn attributes(entry: &Entry) -> Vec<FlagNameAttribute<'static>> {
    let extension = |name: &'static str| FlagNameAttribute::from(Atom::unvalidated(name));
    let mut found = vec![extension(if entry.has_children {
        "HasChildren"
    } else {
        "HasNoChildren"
    })];
    match &entry.folder {
        None => found.push(FlagNameAttribute::Noselect),
        Some(folder) => {
            // Stored as `\Sent` and so on; the backslash is added again on the wire.
            let special = folder
                .special_use
                .as_deref()
                .map(|name| name.trim_start_matches('\\').to_owned());
            if let Some(atom) = special.and_then(|name| Atom::try_from(name).ok()) {
                found.push(FlagNameAttribute::from(atom));
            }
        }
    }
    found
}

pub(crate) enum Listing {
    All,
    Subscribed,
}

impl Session {
    pub(crate) fn list(
        &mut self,
        tag: &Tag<'static>,
        (reference, wildcard, listing): (&Mailbox<'_>, &ListMailbox<'_>, Listing),
        context: &Context<'_>,
    ) -> Outcome {
        let account = self.account(tag)?;
        let respond = |items, name: Mailbox<'static>| {
            data(match listing {
                Listing::All => Data::List {
                    items,
                    delimiter: delimiter(),
                    mailbox: name,
                },
                Listing::Subscribed => Data::Lsub {
                    items,
                    delimiter: delimiter(),
                    mailbox: name,
                },
            })
        };
        let mut responses = Vec::new();
        let wanted = pattern(reference, wildcard).ok_or(StoreError::InvalidFolderName)?;
        if wanted.is_empty() {
            // RFC 3501 6.3.8: an empty pattern asks for the delimiter.
            if let Some(root) = mailbox("") {
                responses.push(respond(vec![FlagNameAttribute::Noselect], root));
            }
        } else {
            let mut folders = context.store.folders(account.id)?;
            if matches!(listing, Listing::Subscribed) {
                folders.retain(|folder| folder.subscribed);
            }
            for (name, entry) in hierarchy(folders) {
                if let Some(wire) = matches(&wanted, &name).then(|| mailbox(&name)).flatten() {
                    responses.push(respond(attributes(&entry), wire));
                }
            }
        }
        responses.push(ok(tag, "listed"));
        Ok(responses)
    }

    pub(crate) fn status(
        &mut self,
        tag: &Tag<'static>,
        (target, wanted): (Mailbox<'static>, &[StatusDataItemName]),
        context: &Context<'_>,
    ) -> Outcome {
        let account = self.account(tag)?;
        let folder = find(context, account.id, &target)?;
        let messages = context.store.messages(folder.id)?;
        let count = |size: usize| u32::try_from(size).unwrap_or(u32::MAX);
        let items: Vec<StatusDataItem> = wanted
            .iter()
            .filter_map(|name| {
                Some(match name {
                    StatusDataItemName::Messages => StatusDataItem::Messages(count(messages.len())),
                    StatusDataItemName::Recent => StatusDataItem::Recent(0),
                    StatusDataItemName::UidNext => {
                        StatusDataItem::UidNext(NonZeroU32::new(folder.uidnext)?)
                    }
                    StatusDataItemName::UidValidity => {
                        StatusDataItem::UidValidity(NonZeroU32::new(folder.uidvalidity)?)
                    }
                    StatusDataItemName::Unseen => StatusDataItem::Unseen(count(
                        messages
                            .iter()
                            .filter(|message| !message.flags.contains(Flags::SEEN))
                            .count(),
                    )),
                    _ => return None,
                })
            })
            .collect();
        Ok(vec![
            data(Data::Status {
                mailbox: target,
                items: items.into(),
            }),
            ok(tag, "status"),
        ])
    }

    /// `SELECT`, or `EXAMINE` when `read_only`. A failure leaves no mailbox selected.
    pub(crate) fn select(
        &mut self,
        tag: &Tag<'static>,
        (target, read_only): (&Mailbox<'_>, bool),
        context: &Context<'_>,
    ) -> Outcome {
        let account = self.account(tag)?;
        self.state = State::Authenticated(account.clone());
        let folder = find(context, account.id, target)?;
        let mut view = View::open(context.store, folder.id, folder.uidvalidity)?;
        view.read_only = read_only;
        let mut responses = selection(&view, &folder);
        let access = if read_only {
            Code::ReadOnly
        } else {
            Code::ReadWrite
        };
        responses.push(ok_with(tag, access, "selected"));
        self.state = State::Selected(account, view);
        Ok(responses)
    }

    pub(crate) fn create(
        &mut self,
        tag: &Tag<'static>,
        target: &Mailbox<'_>,
        context: &mut Context<'_>,
    ) -> Outcome {
        let account = self.account(tag)?;
        let name = name_of(target).ok_or(StoreError::InvalidFolderName)?;
        // RFC 3501 6.3.3: a trailing delimiter only says that children will follow.
        let name = name.strip_suffix(DELIMITER).unwrap_or(&name);
        let existing = context.store.folders(account.id)?;
        let have = |wanted: &str| existing.iter().any(|folder| folder.name == wanted);
        if have(name) {
            return Err(StoreError::FolderExists);
        }
        let levels: Vec<&str> = name
            .match_indices(DELIMITER)
            .filter_map(|(at, _)| name.get(..at))
            .filter(|parent| !have(parent))
            .chain(std::iter::once(name))
            .collect();
        if existing.len() + levels.len() > MOST_FOLDERS {
            return Ok(vec![no_with(tag, code("LIMIT"), "too many mailboxes")]);
        }
        for level in levels {
            context
                .store
                .create_folder(account.id, level, context.now)?;
        }
        Ok(vec![ok(tag, "created")])
    }

    pub(crate) fn delete(
        &mut self,
        tag: &Tag<'static>,
        target: &Mailbox<'_>,
        context: &mut Context<'_>,
    ) -> Outcome {
        let account = self.account(tag)?;
        let name = name_of(target).ok_or(StoreError::NotFound)?;
        let deleted = find(context, account.id, target).ok();
        context.store.delete_folder(account.id, &name)?;
        self.changed = true;
        if let (State::Selected(_, view), Some(folder)) = (&self.state, deleted)
            && view.folder == folder.id
        {
            self.state = State::Authenticated(account);
        }
        Ok(vec![ok(tag, "deleted")])
    }

    pub(crate) fn rename(
        &mut self,
        tag: &Tag<'static>,
        (from, to): (&Mailbox<'_>, &Mailbox<'_>),
        context: &mut Context<'_>,
    ) -> Outcome {
        let account = self.account(tag)?;
        let from = name_of(from).ok_or(StoreError::NotFound)?;
        let to = name_of(to).ok_or(StoreError::InvalidFolderName)?;
        context.store.rename_folder(account.id, &from, &to)?;
        self.changed = true;
        Ok(vec![ok(tag, "renamed")])
    }

    pub(crate) fn subscribe(
        &mut self,
        tag: &Tag<'static>,
        (target, subscribed): (&Mailbox<'_>, bool),
        context: &mut Context<'_>,
    ) -> Outcome {
        let account = self.account(tag)?;
        let folder = find(context, account.id, target)?;
        context.store.set_subscribed(folder.id, subscribed)?;
        Ok(vec![ok(tag, "done")])
    }

    /// The one namespace: the user's own, with no prefix.
    pub(crate) fn namespace(tag: &Tag<'static>) -> Vec<Response<'static>> {
        vec![
            data(Data::Namespace {
                personal: vec![Namespace::new(crate::strings::text(""), delimiter())],
                other: Vec::new(),
                shared: Vec::new(),
            }),
            ok(tag, "namespace"),
        ]
    }

    /// The signed-in account. Callers have already refused unauthenticated connections.
    pub(crate) fn account(&self, tag: &Tag<'static>) -> Result<Account, StoreError> {
        match &self.state {
            State::Authenticated(account) | State::Selected(account, _) => Ok(account.clone()),
            State::NotAuthenticated => {
                tracing::error!(component = "imap", ?tag, "command ran without an account");
                Err(StoreError::NotFound)
            }
        }
    }

    pub(crate) fn not_selected(tag: &Tag<'static>) -> Outcome {
        Ok(vec![no(tag, "select a mailbox first")])
    }
}

/// The untagged responses of a successful `SELECT`.
fn selection(view: &View, folder: &Folder) -> Vec<Response<'static>> {
    let flags = view.flags();
    let mut permanent: Vec<FlagPerm<'static>> = flags.iter().cloned().map(FlagPerm::Flag).collect();
    permanent.push(FlagPerm::Asterisk);
    if view.read_only {
        permanent.clear();
    }
    let mut responses = vec![
        data(Data::Flags(flags)),
        data(Data::Exists(view.count())),
        data(Data::Recent(0)),
        note(Code::PermanentFlags(permanent), "permanent flags"),
    ];
    let unseen = view
        .numbered()
        .find(|(_, known)| !known.marks.flags.contains(Flags::SEEN))
        .map(|(picked, _)| picked.sequence);
    if let Some(unseen) = unseen {
        responses.push(note(Code::Unseen(unseen), "first unread"));
    }
    if let Some(next) = NonZeroU32::new(folder.uidnext) {
        responses.push(note(Code::UidNext(next), "next UID"));
    }
    if let Some(validity) = NonZeroU32::new(view.uidvalidity) {
        responses.push(note(Code::UidValidity(validity), "UID validity"));
    }
    responses
}
