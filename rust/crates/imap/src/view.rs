//! The selected mailbox as this client currently knows it: message sequence numbers are
//! positions in this list, so it changes only when the client has been told.

use std::collections::{BTreeSet, HashMap};
use std::num::NonZeroU32;

use imap_types::core::{Atom, Vec1};
use imap_types::fetch::MessageDataItem;
use imap_types::flag::Flag;
use imap_types::response::{Data, Response};
use imap_types::sequence::SequenceSet;
use mailadmin_store::{FolderId, Message, Store, StoreError, Uid};

use crate::flags::{Marks, offered};
use crate::respond::data;
use crate::sequence::contains;

#[derive(Debug, Clone)]
pub(crate) struct Known {
    pub(crate) uid: Uid,
    pub(crate) marks: Marks,
}

#[derive(Debug)]
pub(crate) struct View {
    pub(crate) folder: FolderId,
    pub(crate) read_only: bool,
    pub(crate) uidvalidity: u32,
    pub(crate) known: Vec<Known>,
    /// Keywords the client has been told of in a `FLAGS` response.
    announced: BTreeSet<String>,
}

fn known(message: &Message) -> Known {
    Known {
        uid: message.uid,
        marks: Marks {
            flags: message.flags,
            keywords: message.keywords.clone(),
        },
    }
}

/// A sequence number and UID of one message of the view.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Picked {
    pub(crate) sequence: NonZeroU32,
    pub(crate) uid: Uid,
}

impl View {
    pub(crate) fn open(
        store: &Store,
        folder: FolderId,
        uidvalidity: u32,
    ) -> Result<Self, StoreError> {
        let known: Vec<Known> = store.messages(folder)?.iter().map(known).collect();
        Ok(Self {
            folder,
            read_only: false,
            uidvalidity,
            announced: known
                .iter()
                .flat_map(|entry| entry.marks.keywords.iter().cloned())
                .collect(),
            known,
        })
    }

    /// Every flag the client may meet here.
    pub(crate) fn flags(&self) -> Vec<Flag<'static>> {
        let keywords = self
            .announced
            .iter()
            .filter_map(|word| Atom::try_from(word.clone()).ok())
            .map(Flag::Keyword);
        offered().into_iter().chain(keywords).collect()
    }

    /// A new `FLAGS` response if `keywords` holds one the client has not been told of; it
    /// must come before any message that carries it (RFC 3501 7.2.6).
    pub(crate) fn announce<'a>(
        &mut self,
        keywords: impl IntoIterator<Item = &'a String>,
    ) -> Option<Response<'static>> {
        let mut new = false;
        for word in keywords {
            new |= !self.announced.contains(word) && self.announced.insert(word.clone());
        }
        new.then(|| data(Data::Flags(self.flags())))
    }

    pub(crate) fn count(&self) -> u32 {
        u32::try_from(self.known.len()).unwrap_or(u32::MAX)
    }

    /// The messages `set` names, by sequence number or by UID.
    pub(crate) fn pick(&self, set: &SequenceSet, by_uid: bool) -> Vec<Picked> {
        let largest = if by_uid {
            self.known.last().map_or(0, |last| last.uid.0)
        } else {
            self.count()
        };
        self.numbered()
            .filter(|(picked, _)| {
                let number = if by_uid {
                    picked.uid.0
                } else {
                    picked.sequence.get()
                };
                contains(set, number, largest)
            })
            .map(|(picked, _)| picked)
            .collect()
    }

    pub(crate) fn numbered(&self) -> impl Iterator<Item = (Picked, &Known)> {
        self.known.iter().enumerate().filter_map(|(index, known)| {
            let sequence = u32::try_from(index + 1).ok().and_then(NonZeroU32::new)?;
            let picked = Picked {
                sequence,
                uid: known.uid,
            };
            Some((picked, known))
        })
    }

    pub(crate) fn marks(&self, picked: Picked) -> Option<&Marks> {
        let index = usize::try_from(picked.sequence.get()).ok()? - 1;
        self.known.get(index).map(|known| &known.marks)
    }

    pub(crate) fn set_marks(&mut self, picked: Picked, marks: Marks) {
        let index = usize::try_from(picked.sequence.get()).unwrap_or(0);
        if let Some(known) = index.checked_sub(1).and_then(|i| self.known.get_mut(i)) {
            known.marks = marks;
        }
    }

    /// Brings the view up to date with the store and returns what to tell the client.
    /// Removals are only taken in when `expunges` may be sent now (RFC 3501 7.4.1).
    pub(crate) fn refresh(
        &mut self,
        store: &Store,
        expunges: bool,
    ) -> Result<Vec<Response<'static>>, StoreError> {
        let current = store.messages(self.folder)?;
        let by_uid: HashMap<u32, &Message> = current
            .iter()
            .map(|message| (message.uid.0, message))
            .collect();
        let mut told = Vec::new();
        told.extend(self.announce(current.iter().flat_map(|message| &message.keywords)));
        let highest = self.known.last().map_or(0, |last| last.uid.0);
        if expunges {
            self.drop_removed(&by_uid, &mut told);
        }
        self.take_changes(&by_uid, &mut told);
        let before = self.known.len();
        self.known.extend(
            current
                .iter()
                .filter(|message| message.uid.0 > highest)
                .map(known),
        );
        if self.known.len() > before {
            told.push(data(Data::Exists(self.count())));
            told.push(data(Data::Recent(0)));
        }
        Ok(told)
    }

    /// From the end, so that the numbers still to be reported do not shift.
    fn drop_removed(
        &mut self,
        current: &HashMap<u32, &Message>,
        told: &mut Vec<Response<'static>>,
    ) {
        for index in (0..self.known.len()).rev() {
            let gone = self
                .known
                .get(index)
                .is_some_and(|known| !current.contains_key(&known.uid.0));
            if gone {
                self.known.remove(index);
                if let Some(sequence) = u32::try_from(index + 1).ok().and_then(NonZeroU32::new) {
                    told.push(data(Data::Expunge(sequence)));
                }
            }
        }
    }

    fn take_changes(
        &mut self,
        current: &HashMap<u32, &Message>,
        told: &mut Vec<Response<'static>>,
    ) {
        for (index, entry) in self.known.iter_mut().enumerate() {
            let Some(message) = current.get(&entry.uid.0) else {
                continue;
            };
            let new = known(message);
            if new.marks != entry.marks {
                entry.marks = new.marks;
                let sequence = u32::try_from(index + 1).ok().and_then(NonZeroU32::new);
                if let Some(sequence) = sequence {
                    told.extend(flags_response(sequence, entry.uid, &entry.marks));
                }
            }
        }
    }
}

/// `* n FETCH (UID u FLAGS (...))`.
pub(crate) fn flags_response(
    sequence: NonZeroU32,
    uid: Uid,
    marks: &Marks,
) -> Option<Response<'static>> {
    let mut items = vec![MessageDataItem::Flags(marks.to_wire())];
    if let Some(uid) = NonZeroU32::new(uid.0) {
        items.push(MessageDataItem::Uid(uid));
    }
    let items = Vec1::try_from(items).ok()?;
    Some(data(Data::Fetch {
        seq: sequence,
        items,
    }))
}
