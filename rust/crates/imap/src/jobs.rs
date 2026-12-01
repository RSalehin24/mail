//! Commands whose work is done a piece at a time (`FETCH`, `SEARCH`): the caller releases the
//! store between pieces, so that one large request does not stop everyone else.

use std::collections::VecDeque;
use std::num::NonZeroU32;

use imap_types::core::Tag;
use imap_types::fetch::MessageDataItemName;
use imap_types::response::{Data, Response};
use imap_types::search::SearchKey;
use mailadmin_store::{Store, StoreError};

use crate::fetch;
use crate::flags::Marks;
use crate::respond::{data, no, ok};
use crate::search::{self, Candidate};
use crate::session::{Session, State, failed};
use crate::view::{Picked, View};

/// A search stops a piece after this many messages or bytes read.
const SEARCH_MESSAGES: usize = 20;
const SEARCH_BYTES: u64 = 4 * 1024 * 1024;

/// A command under way.
#[derive(Debug)]
pub struct Job {
    pub(crate) tag: Tag<'static>,
    /// Told before anything else: what changed in the mailbox.
    pub(crate) before: Vec<Response<'static>>,
    pub(crate) waiting: VecDeque<Picked>,
    pub(crate) work: Work,
    pub(crate) finished: bool,
}

#[derive(Debug)]
pub(crate) enum Work {
    Fetch(Vec<MessageDataItemName<'static>>),
    Search {
        keys: Vec<SearchKey<'static>>,
        by_uid: bool,
        found: Vec<NonZeroU32>,
    },
}

impl Session {
    /// How many bytes of message data the next piece of `job` will hold, so that the caller
    /// can limit how much is held at once.
    pub fn next_load(&self, job: &Job, store: &Store) -> Result<u64, StoreError> {
        let State::Selected(_, view) = &self.state else {
            return Ok(0);
        };
        let reads = matches!(&job.work, Work::Fetch(names) if fetch::reads_message(names));
        match job.waiting.front() {
            Some(picked) if reads && job.before.is_empty() => Ok(store
                .message(view.folder, picked.uid)?
                .map_or(0, |message| message.size)),
            _ => Ok(0),
        }
    }

    /// The next responses of a job (possibly none yet); `None` once it is over.
    pub fn stream_next(
        &mut self,
        job: &mut Job,
        store: &mut Store,
    ) -> Option<Vec<Response<'static>>> {
        if !job.before.is_empty() {
            return Some(std::mem::take(&mut job.before));
        }
        if job.finished {
            return None;
        }
        let State::Selected(_, view) = &mut self.state else {
            return None;
        };
        let step = match &mut job.work {
            Work::Fetch(names) => match job.waiting.pop_front() {
                None => {
                    job.finished = true;
                    Ok(vec![ok(&job.tag, "fetch done")])
                }
                Some(picked) => match crate::fetching::one(view, store, (picked, names)) {
                    Ok(Some(fetched)) => {
                        self.changed |= fetched.marked_read;
                        Ok(fetched.responses)
                    }
                    Ok(None) => {
                        job.finished = true;
                        // It may have been marked read before the size was known.
                        self.changed = true;
                        Ok(vec![no(&job.tag, "too much data asked for at once")])
                    }
                    Err(error) => Err(error),
                },
            },
            Work::Search {
                keys,
                by_uid,
                found,
            } => search_some(view, store, (keys, *by_uid), (&mut job.waiting, found)).map(|()| {
                if !job.waiting.is_empty() {
                    return Vec::new();
                }
                job.finished = true;
                vec![
                    data(Data::Search(std::mem::take(found))),
                    ok(&job.tag, "searched"),
                ]
            }),
        };
        Some(step.unwrap_or_else(|error| {
            job.finished = true;
            vec![failed(&job.tag, &error)]
        }))
    }
}

/// Tests the next few messages of a search.
fn search_some(
    view: &View,
    store: &Store,
    (keys, by_uid): (&[SearchKey<'static>], bool),
    (waiting, found): (&mut VecDeque<Picked>, &mut Vec<NonZeroU32>),
) -> Result<(), StoreError> {
    let largest_uid = view.known.last().map_or(0, |last| last.uid.0);
    let largest_sequence = view.count();
    let content = keys.iter().any(search::needs_content);
    let mut bytes_read = 0;
    for _ in 0..SEARCH_MESSAGES {
        if bytes_read >= SEARCH_BYTES {
            break;
        }
        let Some(picked) = waiting.pop_front() else {
            break;
        };
        let Some(stored) = store.message(view.folder, picked.uid)? else {
            continue;
        };
        let marks: Marks = view.marks(picked).cloned().unwrap_or_default();
        // Read and parsed once, whatever the number of keys.
        let raw = if content {
            bytes_read += stored.size;
            Some(store.read(view.folder, picked.uid)?)
        } else {
            None
        };
        let candidate = Candidate {
            sequence: picked.sequence.get(),
            largest_sequence,
            largest_uid,
            stored: &stored,
            marks: &marks,
            message: raw.as_deref().and_then(crate::mime::parse),
        };
        if keys.iter().all(|key| search::matches(key, &candidate)) {
            let number = if by_uid {
                NonZeroU32::new(picked.uid.0)
            } else {
                Some(picked.sequence)
            };
            found.extend(number);
        }
    }
    Ok(())
}
