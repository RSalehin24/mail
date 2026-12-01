//! Commands about mailboxes as a whole: `LIST`, `LSUB`, `STATUS`, `SELECT`, `EXAMINE`,
//! `CREATE`, `DELETE`, `RENAME`, `SUBSCRIBE` and `NAMESPACE`.

use std::collections::BTreeMap;

use mailadmin_store::{AccountId, Flags, Folder, StoreError};

use crate::command::{StatusItem, Tag};
use crate::flags::is_keyword;
use crate::names::{DELIMITER, matches, name_of, pattern};
use crate::respond::{no, no_with, note, ok, ok_with};
use crate::response::{self, Response};
use crate::session::{Account, Context, Outcome, Session, State};
use crate::view::View;

/// A client cannot make more folders than this.
const MOST_FOLDERS: usize = 500;

/// A folder of the account by the name the client gave.
pub(crate) fn find(
    context: &Context<'_>,
    account: AccountId,
    target: &[u8],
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

fn attributes(entry: &Entry) -> Vec<String> {
    let mut found = vec![if entry.has_children {
        "\\HasChildren".to_owned()
    } else {
        "\\HasNoChildren".to_owned()
    }];
    match &entry.folder {
        None => found.push("\\Noselect".to_owned()),
        Some(folder) => {
            // Stored as `\Sent` and so on; only a well-formed name is written.
            let special = folder
                .special_use
                .as_deref()
                .map(|name| name.trim_start_matches('\\'))
                .filter(|name| is_keyword(name));
            found.extend(special.map(|name| format!("\\{name}")));
        }
    }
    found
}

#[derive(Clone, Copy)]
pub(crate) enum Listing {
    All,
    Subscribed,
}

impl Session {
    pub(crate) fn list(
        &mut self,
        tag: &Tag,
        (reference, wildcard, listing): (&[u8], &[u8], Listing),
        context: &Context<'_>,
    ) -> Outcome {
        let account = self.account(tag)?;
        let command = match listing {
            Listing::All => "LIST",
            Listing::Subscribed => "LSUB",
        };
        let mut responses = Vec::new();
        let wanted = pattern(reference, wildcard).ok_or(StoreError::InvalidFolderName)?;
        if wanted.is_empty() {
            // RFC 3501 6.3.8: an empty pattern asks for the delimiter.
            let root = ["\\Noselect".to_owned()];
            responses.push(response::listing(command, &root, b""));
        } else {
            let mut folders = context.store.folders(account.id)?;
            if matches!(listing, Listing::Subscribed) {
                folders.retain(|folder| folder.subscribed);
            }
            let found = hierarchy(folders)
                .into_iter()
                .filter(|(name, _)| matches(&wanted, name));
            responses.extend(found.map(|(name, entry)| {
                response::listing(command, &attributes(&entry), name.as_bytes())
            }));
        }
        responses.push(ok(tag, "listed"));
        Ok(responses)
    }

    pub(crate) fn status(
        &mut self,
        tag: &Tag,
        (target, wanted): (&[u8], &[StatusItem]),
        context: &Context<'_>,
    ) -> Outcome {
        let account = self.account(tag)?;
        let folder = find(context, account.id, target)?;
        let messages = context.store.messages(folder.id)?;
        let count = |size: usize| u32::try_from(size).unwrap_or(u32::MAX);
        let items: Vec<(&str, u32)> = wanted
            .iter()
            .filter_map(|item| {
                Some(match item {
                    StatusItem::Messages => ("MESSAGES", count(messages.len())),
                    StatusItem::Recent => ("RECENT", 0),
                    StatusItem::UidNext => ("UIDNEXT", folder.uidnext),
                    StatusItem::UidValidity => ("UIDVALIDITY", folder.uidvalidity),
                    StatusItem::Unseen => (
                        "UNSEEN",
                        count(
                            messages
                                .iter()
                                .filter(|message| !message.flags.contains(Flags::SEEN))
                                .count(),
                        ),
                    ),
                    StatusItem::Deleted => return None,
                })
            })
            .collect();
        Ok(vec![
            response::mailbox_status(target, &items),
            ok(tag, "status"),
        ])
    }

    /// `SELECT`, or `EXAMINE` when `read_only`. A failure leaves no mailbox selected.
    pub(crate) fn select(
        &mut self,
        tag: &Tag,
        (target, read_only): (&[u8], bool),
        context: &Context<'_>,
    ) -> Outcome {
        let account = self.account(tag)?;
        self.state = State::Authenticated(account.clone());
        let folder = find(context, account.id, target)?;
        let mut view = View::open(context.store, folder.id, folder.uidvalidity)?;
        view.read_only = read_only;
        let mut responses = selection(&view, &folder);
        let access = if read_only { "READ-ONLY" } else { "READ-WRITE" };
        responses.push(ok_with(tag, access, "selected"));
        self.state = State::Selected(account, view);
        Ok(responses)
    }

    pub(crate) fn create(
        &mut self,
        tag: &Tag,
        target: &[u8],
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
            return Ok(vec![no_with(tag, "LIMIT", "too many mailboxes")]);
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
        tag: &Tag,
        target: &[u8],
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
        tag: &Tag,
        (from, to): (&[u8], &[u8]),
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
        tag: &Tag,
        (target, subscribed): (&[u8], bool),
        context: &mut Context<'_>,
    ) -> Outcome {
        let account = self.account(tag)?;
        let folder = find(context, account.id, target)?;
        context.store.set_subscribed(folder.id, subscribed)?;
        Ok(vec![ok(tag, "done")])
    }

    /// The one namespace: the user's own, with no prefix.
    pub(crate) fn namespace(tag: &Tag) -> Vec<Response> {
        vec![response::namespace(), ok(tag, "namespace")]
    }

    /// The signed-in account. Callers have already refused unauthenticated connections.
    pub(crate) fn account(&self, tag: &Tag) -> Result<Account, StoreError> {
        match &self.state {
            State::Authenticated(account) | State::Selected(account, _) => Ok(account.clone()),
            State::NotAuthenticated => {
                tracing::error!(component = "imap", ?tag, "command ran without an account");
                Err(StoreError::NotFound)
            }
        }
    }

    pub(crate) fn not_selected(tag: &Tag) -> Outcome {
        Ok(vec![no(tag, "select a mailbox first")])
    }
}

/// The untagged responses of a successful `SELECT`.
fn selection(view: &View, folder: &Folder) -> Vec<Response> {
    let flags = view.flags();
    let mut permanent = flags.clone();
    permanent.push("\\*".to_owned());
    if view.read_only {
        permanent.clear();
    }
    let permanent = format!("PERMANENTFLAGS ({})", permanent.join(" "));
    let mut responses = vec![
        response::flags(&flags),
        response::exists(view.count()),
        response::recent(0),
        note(&permanent, "permanent flags"),
    ];
    let unseen = view
        .numbered()
        .find(|(_, known)| !known.marks.flags.contains(Flags::SEEN))
        .map(|(picked, _)| picked.sequence);
    if let Some(unseen) = unseen {
        responses.push(note(&format!("UNSEEN {unseen}"), "first unread"));
    }
    if folder.uidnext > 0 {
        responses.push(note(&format!("UIDNEXT {}", folder.uidnext), "next UID"));
    }
    if view.uidvalidity > 0 {
        let validity = format!("UIDVALIDITY {}", view.uidvalidity);
        responses.push(note(&validity, "UID validity"));
    }
    responses
}
