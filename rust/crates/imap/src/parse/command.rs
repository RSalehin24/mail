//! The command line: a tag, a name and its arguments.

use mailadmin_core::{Secret, decode_base64};

use super::{Input, Invalid, Parsed};
use crate::chars;
use crate::command::{Bytes, Command, CommandBody, Flag, StatusItem, StoreKind, Tag};

/// The one command in `bytes`, which must end in CR LF.
pub fn command(bytes: &[u8]) -> Result<Command, Invalid> {
    let mut input = Input::new(bytes);
    let tag = Tag::parse(input.take_while(|byte| chars::is_astring(byte) && byte != b'+'))
        .ok_or(Invalid)?;
    input.space()?;
    let body = input.command_body()?;
    input.expect("\r\n")?;
    if input.is_empty() {
        Ok(Command { tag, body })
    } else {
        Err(Invalid)
    }
}

impl Input<'_> {
    /// The command's name, in capitals.
    fn name(&mut self) -> Parsed<String> {
        let name = self.take_some(|byte| byte.is_ascii_alphabetic())?;
        Ok(String::from_utf8_lossy(name).to_ascii_uppercase())
    }

    fn command_body(&mut self) -> Parsed<CommandBody> {
        let name = self.name()?;
        if let Some(body) = without_arguments(&name) {
            return Ok(body);
        }
        self.space()?;
        match name.as_str() {
            "UID" => self.uid_command(),
            "FETCH" | "STORE" | "COPY" | "MOVE" | "SEARCH" => self.message_command(&name, false),
            _ => self.other_command(&name),
        }
    }

    fn uid_command(&mut self) -> Parsed<CommandBody> {
        let name = self.name()?;
        self.space()?;
        if name == "EXPUNGE" {
            self.sequence_set().map(CommandBody::UidExpunge)
        } else {
            self.message_command(&name, true)
        }
    }

    /// The commands that may follow `UID`, their name and the space read.
    fn message_command(&mut self, name: &str, uid: bool) -> Parsed<CommandBody> {
        if name == "SEARCH" {
            return self.search(uid);
        }
        let set = self.sequence_set()?;
        self.space()?;
        Ok(match name {
            "FETCH" => CommandBody::Fetch {
                set,
                items: self.fetch_items()?,
                uid,
            },
            "STORE" => {
                let (kind, silent, flags) = self.store_flags()?;
                CommandBody::Store {
                    set,
                    kind,
                    silent,
                    flags,
                    uid,
                }
            }
            "COPY" => CommandBody::Copy {
                set,
                mailbox: self.astring()?,
                uid,
            },
            "MOVE" => CommandBody::Move {
                set,
                mailbox: self.astring()?,
                uid,
            },
            _ => return Err(Invalid),
        })
    }

    fn other_command(&mut self, name: &str) -> Parsed<CommandBody> {
        Ok(match name {
            "ID" => self.id()?,
            "LOGIN" => self.login()?,
            "AUTHENTICATE" => self.authenticate()?,
            "ENABLE" => self.enable()?,
            "LIST" => {
                let (reference, pattern) = self.reference_and_pattern()?;
                CommandBody::List { reference, pattern }
            }
            "LSUB" => {
                let (reference, pattern) = self.reference_and_pattern()?;
                CommandBody::Lsub { reference, pattern }
            }
            "STATUS" => self.status()?,
            "SELECT" => CommandBody::Select(self.astring()?),
            "EXAMINE" => CommandBody::Examine(self.astring()?),
            "CREATE" => CommandBody::Create(self.astring()?),
            "DELETE" => CommandBody::Delete(self.astring()?),
            "SUBSCRIBE" => CommandBody::Subscribe(self.astring()?),
            "UNSUBSCRIBE" => CommandBody::Unsubscribe(self.astring()?),
            "RENAME" => {
                let from = self.astring()?;
                self.space()?;
                CommandBody::Rename {
                    from,
                    to: self.astring()?,
                }
            }
            "APPEND" => self.append()?,
            _ => return Err(Invalid),
        })
    }

    fn login(&mut self) -> Parsed<CommandBody> {
        let username = self.astring()?;
        self.space()?;
        Ok(CommandBody::Login {
            username,
            password: Secret::new(self.astring()?),
        })
    }

    /// `mechanism [SP (base64 / "=")]`; `=` stands for empty data (RFC 4959).
    fn authenticate(&mut self) -> Parsed<CommandBody> {
        let plain = self.atom()?.eq_ignore_ascii_case("PLAIN");
        let initial = if self.accept(" ") {
            let text = self.take_some(|byte| byte != b'\r')?;
            let data = match text {
                b"=" => Vec::new(),
                text => decode_base64(text).ok_or(Invalid)?,
            };
            Some(Secret::new(data))
        } else {
            None
        };
        Ok(CommandBody::Authenticate { plain, initial })
    }

    /// `NIL` or a list of name and value pairs, which is read and dropped. Some clients put a
    /// space before the closing parenthesis, which is let pass.
    fn id(&mut self) -> Parsed<CommandBody> {
        if self.accept("NIL") {
            return Ok(CommandBody::Id);
        }
        self.expect("(")?;
        let mut first = true;
        while !(self.accept(")") || self.accept(" )")) {
            if !first {
                self.space()?;
            }
            self.string()?;
            self.space()?;
            self.nstring()?;
            first = false;
        }
        Ok(CommandBody::Id)
    }

    fn enable(&mut self) -> Parsed<CommandBody> {
        self.atom()?;
        while self.accept(" ") {
            self.atom()?;
        }
        Ok(CommandBody::Enable)
    }

    fn reference_and_pattern(&mut self) -> Parsed<(Bytes, Bytes)> {
        let reference = self.astring()?;
        self.space()?;
        Ok((reference, self.list_mailbox()?))
    }

    fn status(&mut self) -> Parsed<CommandBody> {
        let mailbox = self.astring()?;
        self.expect(" (")?;
        let items = self.list_or_empty(Self::status_item)?;
        Ok(CommandBody::Status { mailbox, items })
    }

    fn status_item(&mut self) -> Parsed<StatusItem> {
        let name = self.take_some(|byte| byte.is_ascii_alphabetic() || byte == b'-')?;
        Ok(
            match String::from_utf8_lossy(name).to_ascii_uppercase().as_str() {
                "MESSAGES" => StatusItem::Messages,
                "RECENT" => StatusItem::Recent,
                "UIDNEXT" => StatusItem::UidNext,
                "UIDVALIDITY" => StatusItem::UidValidity,
                "UNSEEN" => StatusItem::Unseen,
                "DELETED" | "DELETED-STORAGE" => StatusItem::Deleted,
                _ => return Err(Invalid),
            },
        )
    }

    /// `mailbox [SP flag-list] [SP date-time] SP literal`
    fn append(&mut self) -> Parsed<CommandBody> {
        let mailbox = self.astring()?;
        self.space()?;
        let mut flags = Vec::new();
        if self.accept("(") {
            flags = self.list_or_empty(Self::flag)?;
            self.space()?;
        }
        let mut date = None;
        if self.accept("\"") {
            date = Some(self.date_time()?);
            self.space()?;
        }
        // Only a literal can carry a message.
        if self.peek() != Some(b'{') {
            return Err(Invalid);
        }
        Ok(CommandBody::Append {
            mailbox,
            flags,
            date,
            message: self.string()?,
        })
    }

    /// `["+" / "-"] "FLAGS" [".SILENT"] SP (flag-list / flag *(SP flag))`
    fn store_flags(&mut self) -> Parsed<(StoreKind, bool, Vec<Flag>)> {
        let kind = if self.accept("+") {
            StoreKind::Add
        } else if self.accept("-") {
            StoreKind::Remove
        } else {
            StoreKind::Replace
        };
        self.expect("FLAGS")?;
        let silent = self.accept(".SILENT");
        self.space()?;
        let flags = if self.accept("(") {
            self.list_or_empty(Self::flag)?
        } else {
            let mut flags = vec![self.flag()?];
            while self.accept(" ") {
                flags.push(self.flag()?);
            }
            flags
        };
        Ok((kind, silent, flags))
    }

    fn search(&mut self, uid: bool) -> Parsed<CommandBody> {
        let charset = if self.accept("CHARSET ") {
            let charset = if self.accept("\"") {
                self.quoted()?
            } else {
                self.atom()?.into_bytes()
            };
            self.space()?;
            Some(charset)
        } else {
            None
        };
        Ok(CommandBody::Search {
            charset,
            keys: self.search_keys()?,
            uid,
        })
    }
}

fn without_arguments(name: &str) -> Option<CommandBody> {
    Some(match name {
        "CAPABILITY" => CommandBody::Capability,
        "NOOP" => CommandBody::Noop,
        "LOGOUT" => CommandBody::Logout,
        "IDLE" => CommandBody::Idle,
        "NAMESPACE" => CommandBody::Namespace,
        "CHECK" => CommandBody::Check,
        "CLOSE" => CommandBody::Close,
        "UNSELECT" => CommandBody::Unselect,
        "EXPUNGE" => CommandBody::Expunge,
        _ => return None,
    })
}
