//! Between the stored flags and keywords and their IMAP names.

use mailadmin_store::Flags;

use crate::chars;
use crate::command::Flag;

const MOST_KEYWORDS: usize = 64;
const LONGEST_KEYWORD: usize = 128;

const SYSTEM: [(Flags, Flag, &str); 5] = [
    (Flags::ANSWERED, Flag::Answered, "\\Answered"),
    (Flags::FLAGGED, Flag::Flagged, "\\Flagged"),
    (Flags::DELETED, Flag::Deleted, "\\Deleted"),
    (Flags::SEEN, Flag::Seen, "\\Seen"),
    (Flags::DRAFT, Flag::Draft, "\\Draft"),
];

/// A message's flags and keywords.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Marks {
    pub(crate) flags: Flags,
    /// Sorted, without duplicates.
    pub(crate) keywords: Vec<String>,
}

impl Marks {
    /// What a client sent; `None` for a flag we do not keep or too many or long keywords.
    pub(crate) fn from_wire(flags: &[Flag]) -> Option<Self> {
        let mut marks = Self::default();
        for flag in flags {
            match flag {
                Flag::Keyword(word) => marks.keywords.push(word.clone()),
                // `\Recent` and extension flags are not kept.
                other => {
                    let (bit, ..) = SYSTEM.iter().find(|(_, flag, _)| flag == other)?;
                    marks.flags = marks.flags.with(*bit);
                }
            }
        }
        tidy(&mut marks.keywords);
        marks.within_limits().then_some(marks)
    }

    fn within_limits(&self) -> bool {
        self.keywords.len() <= MOST_KEYWORDS
            && self
                .keywords
                .iter()
                .all(|word| word.len() <= LONGEST_KEYWORD)
    }

    /// These with `other` added.
    pub(crate) fn with(&self, other: &Self) -> Option<Self> {
        let mut keywords = self.keywords.clone();
        keywords.extend(other.keywords.iter().cloned());
        tidy(&mut keywords);
        let marks = Self {
            flags: self.flags.with(other.flags),
            keywords,
        };
        marks.within_limits().then_some(marks)
    }

    /// These with `other` removed.
    pub(crate) fn without(&self, other: &Self) -> Self {
        Self {
            flags: Flags(self.flags.0 & !other.flags.0),
            keywords: self
                .keywords
                .iter()
                .filter(|word| {
                    !other
                        .keywords
                        .iter()
                        .any(|gone| gone.eq_ignore_ascii_case(word))
                })
                .cloned()
                .collect(),
        }
    }

    /// The names as `FETCH` shows them.
    pub(crate) fn to_wire(&self) -> Vec<String> {
        let system = SYSTEM
            .iter()
            .filter(|(bit, ..)| self.flags.contains(*bit))
            .map(|(.., name)| (*name).to_owned());
        let keywords = self
            .keywords
            .iter()
            .filter(|word| is_keyword(word))
            .cloned();
        system.chain(keywords).collect()
    }
}

/// Whether a stored word can be written as a flag (it is an atom).
pub(crate) fn is_keyword(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(chars::is_atom)
}

/// Sorted, each word once whatever its case; the first spelling is kept.
fn tidy(keywords: &mut Vec<String>) {
    // Stable, so earlier spellings stay ahead of later ones.
    keywords.sort_by_key(|word| word.to_ascii_lowercase());
    keywords.dedup_by(|later, earlier| later.eq_ignore_ascii_case(earlier));
}

/// The flags every mailbox offers.
pub(crate) fn offered() -> Vec<String> {
    SYSTEM.iter().map(|(.., name)| (*name).to_owned()).collect()
}
