//! The IMAP session: which command is allowed when, and what it does to the store.
//!
//! No sockets here. The caller parses commands, calls [`Session::command`] and sends what
//! comes back. Two things are handed back to the caller: checking a password (it is slow and
//! must not hold the store) and the [`Job`]s of `FETCH` and `SEARCH`, done a piece at a time.

use mailadmin_core::{Address, Secret};
use mailadmin_store::{AccountId, Store, StoreError};

use crate::command::{Command, CommandBody, FetchItem, Tag};
use crate::fetch;
use crate::jobs::{Job, Work};
use crate::respond::{bad, no, no_with, ok, ok_with};
use crate::response::{self, Response};
use crate::sequence::SequenceSet;
use crate::view::View;

/// Largest message accepted by `APPEND` (03-PROTOCOLS section 8).
pub const LARGEST_MESSAGE: usize = 25 * 1024 * 1024;

/// What the caller must do after a command.
#[derive(Debug)]
pub enum Action {
    /// Send these, in order.
    Respond(Vec<Response>),
    /// Send what [`Session::stream_next`] returns until it returns `None`.
    Stream(Job),
    /// Check the password, then call [`Session::logged_in`].
    Authenticate(Login),
    /// Send these and close the connection.
    Logout(Vec<Response>),
}

/// A password to check.
#[derive(Debug)]
pub struct Login {
    /// The command's tag.
    pub tag: Tag,
    /// The address given, if it is one at all.
    pub address: Option<Address>,
    /// The password given.
    pub password: Secret<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Account {
    pub(crate) id: AccountId,
}

#[derive(Debug)]
pub(crate) enum State {
    NotAuthenticated,
    Authenticated(Account),
    Selected(Account, View),
}

/// The state of one connection.
#[derive(Debug)]
pub struct Session {
    pub(crate) state: State,
    /// Set when a command changes what other connections can see.
    pub(crate) changed: bool,
}

/// The store and the time a command runs at.
#[derive(Debug)]
pub struct Context<'a> {
    /// The open store.
    pub store: &'a mut Store,
    /// Unix time.
    pub now: i64,
}

pub(crate) type Outcome = Result<Vec<Response>, StoreError>;

/// What is offered (03-PROTOCOLS section 5.1).
const CAPABILITIES: &str = "IMAP4REV1 SASL-IR AUTH=PLAIN LITERAL+ IDLE NAMESPACE ID ENABLE \
    UIDPLUS UNSELECT MOVE CHILDREN SPECIAL-USE";

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

impl Session {
    /// A new, unauthenticated connection.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: State::NotAuthenticated,
            changed: false,
        }
    }

    /// The line sent when a client connects.
    #[must_use]
    pub fn greeting() -> Response {
        response::greeting(CAPABILITIES)
    }

    /// Whether a password has been accepted.
    #[must_use]
    pub fn is_authenticated(&self) -> bool {
        !matches!(self.state, State::NotAuthenticated)
    }

    /// Whether anything changed since the last call, so that waiting clients should look.
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// Runs a command of an unknown client that needs no store, so that strangers never make
    /// others wait; gives the command back otherwise.
    pub fn command_offline(&self, command: Command) -> Result<Action, Box<Command>> {
        if self.is_authenticated() {
            return Err(Box::new(command));
        }
        let Command { tag, body } = command;
        Ok(match body {
            CommandBody::Capability => Action::Respond(capability(&tag)),
            CommandBody::Noop => Action::Respond(vec![ok(&tag, "done")]),
            CommandBody::Id => Action::Respond(identification(&tag)),
            CommandBody::Login { username, password } => self.login(tag, (username, password)),
            body => return Err(Box::new(Command { tag, body })),
        })
    }

    /// Whether `IDLE` is allowed now.
    #[must_use]
    pub fn may_idle(&self) -> bool {
        self.is_authenticated()
    }

    /// The credentials in the data of `AUTHENTICATE PLAIN` (RFC 4616): authorisation identity,
    /// user name and password separated by NUL. Acting for another user is not allowed.
    #[must_use]
    pub fn plain_login(tag: Tag, data: &[u8]) -> Option<Login> {
        let text = std::str::from_utf8(data).ok()?;
        let mut pieces = text.split('\0');
        let (identity, user, password) = (pieces.next()?, pieces.next()?, pieces.next()?);
        if pieces.next().is_some() || !(identity.is_empty() || identity == user) {
            return None;
        }
        Some(Login {
            tag,
            address: Address::parse(user).ok(),
            password: Secret::new(password.to_owned()),
        })
    }

    /// The result of checking a [`Login`].
    pub fn logged_in(&mut self, tag: &Tag, account: Option<AccountId>) -> Response {
        match account {
            Some(id) if !self.is_authenticated() => {
                self.state = State::Authenticated(Account { id });
                let code = format!("CAPABILITY {CAPABILITIES}");
                ok_with(tag, &code, "logged in")
            }
            _ => no_with(tag, "AUTHENTICATIONFAILED", "authentication failed"),
        }
    }

    /// Changes made by others, for a client waiting in `IDLE`.
    pub fn changes(&mut self, store: &Store) -> Result<Vec<Response>, StoreError> {
        match &mut self.state {
            State::Selected(_, view) => view.refresh(store, true),
            _ => Ok(Vec::new()),
        }
    }

    /// Runs one command. `AUTHENTICATE` and `IDLE` take more lines, so the connection runs
    /// them itself.
    pub fn command(&mut self, command: Command, context: Context<'_>) -> Action {
        let Command { tag, body } = command;
        match body {
            CommandBody::Capability => Action::Respond(capability(&tag)),
            CommandBody::Logout => {
                Action::Logout(vec![response::bye("closing"), ok(&tag, "logout")])
            }
            CommandBody::Login { username, password } => self.login(tag, (username, password)),
            body => self.other(&tag, body, context),
        }
    }

    fn login(&self, tag: Tag, (username, password): (Vec<u8>, Secret<Vec<u8>>)) -> Action {
        if self.is_authenticated() {
            return Action::Respond(vec![bad(&tag, "already logged in")]);
        }
        let username = String::from_utf8_lossy(&username).into_owned();
        let password = String::from_utf8_lossy(password.expose()).into_owned();
        Action::Authenticate(Login {
            tag,
            address: Address::parse(&username).ok(),
            password: Secret::new(password),
        })
    }

    fn other(&mut self, tag: &Tag, body: CommandBody, mut context: Context<'_>) -> Action {
        let outcome = match body {
            CommandBody::Noop => self.noop(tag, context.store),
            CommandBody::Id => Ok(identification(tag)),
            body if !self.is_authenticated() => {
                drop(body);
                Ok(vec![bad(tag, "log in first")])
            }
            CommandBody::Fetch { set, items, uid } => {
                return self.fetch(tag, (set, items, uid), &mut context);
            }
            CommandBody::Search { charset, keys, uid } => {
                return self.search(tag, (charset, keys, uid), &mut context);
            }
            body => self.authenticated_command(tag, body, &mut context),
        };
        Action::Respond(outcome.unwrap_or_else(|error| vec![failed(tag, &error)]))
    }

    fn noop(&mut self, tag: &Tag, store: &Store) -> Outcome {
        let mut responses = self.changes(store)?;
        responses.push(ok(tag, "done"));
        Ok(responses)
    }
}

/// The reply to a store failure; details go to the log, not to the client.
pub(crate) fn failed(tag: &Tag, error: &StoreError) -> Response {
    match error {
        StoreError::NotFound => no_with(tag, "NONEXISTENT", "no such mailbox or message"),
        StoreError::FolderExists => no_with(tag, "ALREADYEXISTS", "mailbox exists"),
        StoreError::ProtectedFolder => no_with(tag, "CANNOT", "this mailbox is required"),
        StoreError::InvalidFolderName => no_with(tag, "CANNOT", "invalid mailbox name"),
        error => {
            tracing::error!(component = "imap", %error, "command failed");
            no(tag, "server error, try again later")
        }
    }
}

fn capability(tag: &Tag) -> Vec<Response> {
    vec![response::capability(CAPABILITIES), ok(tag, "capability")]
}

fn identification(tag: &Tag) -> Vec<Response> {
    vec![response::identification("mailadmin"), ok(tag, "id")]
}

impl Session {
    fn fetch(
        &mut self,
        tag: &Tag,
        (set, asked, by_uid): (SequenceSet, Vec<FetchItem>, bool),
        context: &mut Context<'_>,
    ) -> Action {
        let State::Selected(_, view) = &mut self.state else {
            return Action::Respond(vec![bad(tag, "select a mailbox first")]);
        };
        let before = match view.refresh(context.store, false) {
            Ok(before) => before,
            Err(error) => return Action::Respond(vec![failed(tag, &error)]),
        };
        let names = fetch::item_names(asked, by_uid);
        if names.len() > fetch::MOST_ITEMS {
            return Action::Respond(vec![bad(tag, "too many items")]);
        }
        Action::Stream(Job {
            tag: tag.clone(),
            waiting: view.pick(&set, by_uid).into(),
            work: Work::Fetch(names),
            before,
            finished: false,
        })
    }
}
