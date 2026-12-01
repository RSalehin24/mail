//! The keys of `SEARCH`.

use super::{Input, Invalid, Parsed};
use crate::command::{Bytes, Day, SearchKey};

/// How deep keys may be nested. Matching and counting them recurses, so this bounds the
/// stack a client can make the server use.
const DEEPEST: usize = 9;

type Text = fn(Bytes) -> SearchKey;
type Dated = fn(Day) -> SearchKey;

impl Input<'_> {
    pub(crate) fn search_keys(&mut self) -> Parsed<Vec<SearchKey>> {
        let mut keys = vec![self.search_key(DEEPEST)?];
        while self.accept(" ") {
            keys.push(self.search_key(DEEPEST)?);
        }
        Ok(keys)
    }

    fn search_key(&mut self, levels: usize) -> Parsed<SearchKey> {
        let levels = levels.checked_sub(1).ok_or(Invalid)?;
        if self.accept("(") {
            let keys = self.list(|input| input.search_key(levels))?;
            return Ok(SearchKey::And(keys));
        }
        if self
            .peek()
            .is_some_and(|byte| byte.is_ascii_digit() || byte == b'*')
        {
            return self.sequence_set().map(SearchKey::Sequences);
        }
        let name = self.take_some(|byte| byte.is_ascii_alphabetic())?;
        let name = String::from_utf8_lossy(name).to_ascii_uppercase();
        if let Some(key) = bare(&name) {
            return Ok(key);
        }
        self.space()?;
        self.search_arguments(&name, levels)
    }

    /// The arguments of the key called `name`, and the key they make.
    fn search_arguments(&mut self, name: &str, levels: usize) -> Parsed<SearchKey> {
        if let Some(key) = of_text(name) {
            return self.astring().map(key);
        }
        if let Some(key) = of_day(name) {
            return self.day().map(key);
        }
        match name {
            "NOT" => Ok(SearchKey::Not(Box::new(self.search_key(levels)?))),
            "OR" => {
                let first = self.search_key(levels)?;
                self.space()?;
                let second = self.search_key(levels)?;
                Ok(SearchKey::Or(Box::new(first), Box::new(second)))
            }
            "KEYWORD" => self.atom().map(SearchKey::Keyword),
            "UNKEYWORD" => self.atom().map(SearchKey::Unkeyword),
            "LARGER" => self.number().map(SearchKey::Larger),
            "SMALLER" => self.number().map(SearchKey::Smaller),
            "UID" => self.sequence_set().map(SearchKey::Uids),
            "HEADER" => {
                let header = self.astring()?;
                self.space()?;
                Ok(SearchKey::Header(header, self.astring()?))
            }
            _ => Err(Invalid),
        }
    }
}

fn bare(name: &str) -> Option<SearchKey> {
    Some(match name {
        "ALL" => SearchKey::All,
        "ANSWERED" => SearchKey::Answered,
        "DELETED" => SearchKey::Deleted,
        "DRAFT" => SearchKey::Draft,
        "FLAGGED" => SearchKey::Flagged,
        "NEW" => SearchKey::New,
        "OLD" => SearchKey::Old,
        "RECENT" => SearchKey::Recent,
        "SEEN" => SearchKey::Seen,
        "UNANSWERED" => SearchKey::Unanswered,
        "UNDELETED" => SearchKey::Undeleted,
        "UNDRAFT" => SearchKey::Undraft,
        "UNFLAGGED" => SearchKey::Unflagged,
        "UNSEEN" => SearchKey::Unseen,
        _ => return None,
    })
}

fn of_text(name: &str) -> Option<Text> {
    Some(match name {
        "FROM" => SearchKey::From,
        "TO" => SearchKey::To,
        "CC" => SearchKey::Cc,
        "BCC" => SearchKey::Bcc,
        "SUBJECT" => SearchKey::Subject,
        "BODY" => SearchKey::Body,
        "TEXT" => SearchKey::Text,
        _ => return None,
    })
}

fn of_day(name: &str) -> Option<Dated> {
    Some(match name {
        "BEFORE" => SearchKey::Before,
        "ON" => SearchKey::On,
        "SINCE" => SearchKey::Since,
        "SENTBEFORE" => SearchKey::SentBefore,
        "SENTON" => SearchKey::SentOn,
        "SENTSINCE" => SearchKey::SentSince,
        _ => return None,
    })
}
