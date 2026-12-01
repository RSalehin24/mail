//! Between the stored flags and keywords and their IMAP names.

use imap_types::core::Atom;
use imap_types::flag::{Flag, FlagFetch};
use mailadmin_store::Flags;

const MOST_KEYWORDS: usize = 64;
const LONGEST_KEYWORD: usize = 128;

const SYSTEM: [(Flags, fn() -> Flag<'static>); 5] = [
    (Flags::ANSWERED, || Flag::Answered),
    (Flags::FLAGGED, || Flag::Flagged),
    (Flags::DELETED, || Flag::Deleted),
    (Flags::SEEN, || Flag::Seen),
    (Flags::DRAFT, || Flag::Draft),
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
    pub(crate) fn from_wire(flags: &[Flag<'_>]) -> Option<Self> {
        let mut marks = Self::default();
        for flag in flags {
            match flag {
                Flag::Keyword(atom) => marks.keywords.push(atom.as_ref().to_owned()),
                Flag::Extension(_) => return None,
                system => {
                    let (bit, _) = SYSTEM.iter().find(|(_, make)| make() == *system)?;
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

    pub(crate) fn to_wire(&self) -> Vec<FlagFetch<'static>> {
        let system = SYSTEM
            .iter()
            .filter(|(bit, _)| self.flags.contains(*bit))
            .map(|(_, make)| make());
        let keywords = self
            .keywords
            .iter()
            .filter_map(|word| Atom::try_from(word.clone()).ok())
            .map(Flag::Keyword);
        system.chain(keywords).map(FlagFetch::Flag).collect()
    }
}

/// Sorted, each word once whatever its case; the first spelling is kept.
fn tidy(keywords: &mut Vec<String>) {
    // Stable, so earlier spellings stay ahead of later ones.
    keywords.sort_by_key(|word| word.to_ascii_lowercase());
    keywords.dedup_by(|later, earlier| later.eq_ignore_ascii_case(earlier));
}

/// The flags every mailbox offers.
pub(crate) fn offered() -> Vec<Flag<'static>> {
    SYSTEM.iter().map(|(_, make)| make()).collect()
}
