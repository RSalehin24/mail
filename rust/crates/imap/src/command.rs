//! The commands a client can send, as the session understands them (RFC 3501 section 9 and
//! the extensions of 03-PROTOCOLS section 5.1). [`crate::parse`] makes them from bytes.

use mailadmin_core::Secret;

use crate::sequence::SequenceSet;

/// The word a client puts before a command and expects back in the reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag(String);

impl Tag {
    /// A tag is one or more atom characters or `]`, without `+`.
    #[must_use]
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let fits = !bytes.is_empty()
            && bytes
                .iter()
                .all(|&byte| crate::chars::is_astring(byte) && byte != b'+');
        fits.then(|| Self(String::from_utf8_lossy(bytes).into_owned()))
    }

    /// The tag as the client wrote it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    /// To be repeated in the reply.
    pub tag: Tag,
    /// What is asked for.
    pub body: CommandBody,
}

/// A mailbox name or search text: bytes, which need not be UTF-8.
pub type Bytes = Vec<u8>;

/// What a command asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandBody {
    /// `CAPABILITY`
    Capability,
    /// `NOOP`
    Noop,
    /// `LOGOUT`
    Logout,
    /// `ID`; what the client says about itself is not kept.
    Id,
    /// `LOGIN`
    Login {
        /// The user name.
        username: Bytes,
        /// The password.
        password: Secret<Bytes>,
    },
    /// `AUTHENTICATE`
    Authenticate {
        /// Whether the mechanism is `PLAIN`, the only one offered.
        plain: bool,
        /// The data sent with the command (RFC 4959).
        initial: Option<Secret<Bytes>>,
    },
    /// `IDLE`
    Idle,
    /// `ENABLE`; nothing that needs enabling is offered.
    Enable,
    /// `NAMESPACE`
    Namespace,
    /// `LIST`
    List {
        /// The name the pattern starts at.
        reference: Bytes,
        /// The pattern, with `*` and `%`.
        pattern: Bytes,
    },
    /// `LSUB`
    Lsub {
        /// The name the pattern starts at.
        reference: Bytes,
        /// The pattern, with `*` and `%`.
        pattern: Bytes,
    },
    /// `STATUS`
    Status {
        /// The mailbox asked about.
        mailbox: Bytes,
        /// What is asked.
        items: Vec<StatusItem>,
    },
    /// `SELECT`
    Select(Bytes),
    /// `EXAMINE`
    Examine(Bytes),
    /// `CREATE`
    Create(Bytes),
    /// `DELETE`
    Delete(Bytes),
    /// `RENAME`
    Rename {
        /// The present name.
        from: Bytes,
        /// The new name.
        to: Bytes,
    },
    /// `SUBSCRIBE`
    Subscribe(Bytes),
    /// `UNSUBSCRIBE`
    Unsubscribe(Bytes),
    /// `APPEND`
    Append {
        /// Where to put the message.
        mailbox: Bytes,
        /// The flags it starts with.
        flags: Vec<Flag>,
        /// Its internal date as Unix time, if given.
        date: Option<i64>,
        /// The message itself.
        message: Bytes,
    },
    /// `CHECK`
    Check,
    /// `CLOSE`
    Close,
    /// `UNSELECT`
    Unselect,
    /// `EXPUNGE`
    Expunge,
    /// `UID EXPUNGE`
    UidExpunge(SequenceSet),
    /// `FETCH` and `UID FETCH`
    Fetch {
        /// Which messages.
        set: SequenceSet,
        /// What about them, macros expanded.
        items: Vec<FetchItem>,
        /// Whether the set holds UIDs.
        uid: bool,
    },
    /// `STORE` and `UID STORE`
    Store {
        /// Which messages.
        set: SequenceSet,
        /// Whether to add, remove or replace.
        kind: StoreKind,
        /// `.SILENT`: do not report the new flags.
        silent: bool,
        /// The flags.
        flags: Vec<Flag>,
        /// Whether the set holds UIDs.
        uid: bool,
    },
    /// `COPY` and `UID COPY`
    Copy {
        /// Which messages.
        set: SequenceSet,
        /// Where to.
        mailbox: Bytes,
        /// Whether the set holds UIDs.
        uid: bool,
    },
    /// `MOVE` and `UID MOVE`
    Move {
        /// Which messages.
        set: SequenceSet,
        /// Where to.
        mailbox: Bytes,
        /// Whether the set holds UIDs.
        uid: bool,
    },
    /// `SEARCH` and `UID SEARCH`
    Search {
        /// The character set the texts are in, if named.
        charset: Option<Bytes>,
        /// All of these must hold.
        keys: Vec<SearchKey>,
        /// Whether to answer with UIDs.
        uid: bool,
    },
}

/// What `STATUS` can be asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusItem {
    /// `MESSAGES`
    Messages,
    /// `RECENT`
    Recent,
    /// `UIDNEXT`
    UidNext,
    /// `UIDVALIDITY`
    UidValidity,
    /// `UNSEEN`
    Unseen,
    /// `DELETED` and `DELETED-STORAGE` (RFC 9051), which are not answered.
    Deleted,
}

/// A flag as a client writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Flag {
    /// `\Answered`
    Answered,
    /// `\Deleted`
    Deleted,
    /// `\Draft`
    Draft,
    /// `\Flagged`
    Flagged,
    /// `\Seen`
    Seen,
    /// Another flag with a backslash; none is kept.
    Extension,
    /// A keyword.
    Keyword(String),
}

/// What `STORE` does with the flags given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreKind {
    /// `FLAGS`
    Replace,
    /// `+FLAGS`
    Add,
    /// `-FLAGS`
    Remove,
}

/// One thing `FETCH` can be asked about a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchItem {
    /// `ENVELOPE`
    Envelope,
    /// `FLAGS`
    Flags,
    /// `INTERNALDATE`
    InternalDate,
    /// `BODYSTRUCTURE`
    BodyStructure,
    /// `BODY` (the structure without extension data)
    Body,
    /// `UID`
    Uid,
    /// `RFC822`
    Rfc822,
    /// `RFC822.HEADER`
    Rfc822Header,
    /// `RFC822.SIZE`
    Rfc822Size,
    /// `RFC822.TEXT`
    Rfc822Text,
    /// `BODY[...]` and `BODY.PEEK[...]`
    BodySection {
        /// Which bytes; `None` is the whole message.
        section: Option<Section>,
        /// `<offset.count>`
        partial: Option<(u32, u32)>,
        /// Whether the message stays unread.
        peek: bool,
    },
}

/// What stands between the brackets of `BODY[...]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// The part numbers, empty for the message itself.
    pub part: Vec<u32>,
    /// Which piece of that part; `None` is its body (only with part numbers).
    pub piece: Option<Piece>,
}

/// A piece of a part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    /// `HEADER`
    Header,
    /// `HEADER.FIELDS (...)`
    HeaderFields(Vec<Bytes>),
    /// `HEADER.FIELDS.NOT (...)`
    HeaderFieldsNot(Vec<Bytes>),
    /// `TEXT`
    Text,
    /// `MIME` (only with part numbers)
    Mime,
}

/// A calendar day as (year, month, day).
pub type Day = (i32, u8, u8);

/// What `SEARCH` looks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchKey {
    /// `(...)`: all of them.
    And(Vec<SearchKey>),
    /// `NOT`
    Not(Box<SearchKey>),
    /// `OR`
    Or(Box<SearchKey>, Box<SearchKey>),
    /// `ALL`
    All,
    /// `ANSWERED`
    Answered,
    /// `DELETED`
    Deleted,
    /// `DRAFT`
    Draft,
    /// `FLAGGED`
    Flagged,
    /// `NEW`
    New,
    /// `OLD`
    Old,
    /// `RECENT`
    Recent,
    /// `SEEN`
    Seen,
    /// `UNANSWERED`
    Unanswered,
    /// `UNDELETED`
    Undeleted,
    /// `UNDRAFT`
    Undraft,
    /// `UNFLAGGED`
    Unflagged,
    /// `UNSEEN`
    Unseen,
    /// `KEYWORD`
    Keyword(String),
    /// `UNKEYWORD`
    Unkeyword(String),
    /// `LARGER`
    Larger(u32),
    /// `SMALLER`
    Smaller(u32),
    /// A set of sequence numbers.
    Sequences(SequenceSet),
    /// `UID`
    Uids(SequenceSet),
    /// `BEFORE`
    Before(Day),
    /// `ON`
    On(Day),
    /// `SINCE`
    Since(Day),
    /// `SENTBEFORE`
    SentBefore(Day),
    /// `SENTON`
    SentOn(Day),
    /// `SENTSINCE`
    SentSince(Day),
    /// `FROM`
    From(Bytes),
    /// `TO`
    To(Bytes),
    /// `CC`
    Cc(Bytes),
    /// `BCC`
    Bcc(Bytes),
    /// `SUBJECT`
    Subject(Bytes),
    /// `HEADER name text`
    Header(Bytes, Bytes),
    /// `BODY`
    Body(Bytes),
    /// `TEXT`
    Text(Bytes),
}
