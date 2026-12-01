//! Producing one message of a `FETCH`, and marking it read when the items ask for that.

use imap_types::core::Vec1;
use imap_types::fetch::MessageDataItemName;
use imap_types::response::{Data, Response};
use mailadmin_store::{Flags, Store, StoreError};

use crate::fetch::{self, Subject};
use crate::flags::Marks;
use crate::respond::data;
use crate::view::{Picked, View};

/// What became of one message.
pub(crate) struct Fetched {
    pub(crate) responses: Vec<Response<'static>>,
    pub(crate) marked_read: bool,
}

/// The responses for one message; none if it has been removed by someone else. `None` if the
/// items ask for too much.
pub(crate) fn one(
    view: &mut View,
    store: &mut Store,
    (picked, names): (Picked, &[MessageDataItemName<'static>]),
) -> Result<Option<Fetched>, StoreError> {
    let mut fetched = Fetched {
        responses: Vec::new(),
        marked_read: false,
    };
    let Some(stored) = store.message(view.folder, picked.uid)? else {
        return Ok(Some(fetched));
    };
    let raw = if fetch::reads_message(names) {
        Some(store.read(view.folder, picked.uid)?)
    } else {
        None
    };
    // The flags as they are now, which another connection may just have changed.
    let mut marks = Marks {
        flags: stored.flags,
        keywords: stored.keywords.clone(),
    };
    let mut names = names.to_vec();
    let unread = !marks.flags.contains(Flags::SEEN);
    if unread && !view.read_only && fetch::marks_seen(&names) {
        marks.flags = marks.flags.with(Flags::SEEN);
        store.set_flags(view.folder, picked.uid, marks.flags)?;
        fetched.marked_read = true;
        // The client is told the new flags together with the data.
        if !names.contains(&MessageDataItemName::Flags) {
            names.push(MessageDataItemName::Flags);
        }
    }
    if names.contains(&MessageDataItemName::Flags) {
        fetched.responses.extend(view.announce(&marks.keywords));
        view.set_marks(picked, marks.clone());
    }
    let subject = Subject {
        stored: &stored,
        marks: &marks,
        raw: raw.as_deref(),
    };
    let Some(items) = fetch::items(&names, &subject) else {
        return Ok(None);
    };
    if let Ok(items) = Vec1::try_from(items) {
        fetched.responses.push(data(Data::Fetch {
            seq: picked.sequence,
            items,
        }));
    }
    Ok(Some(fetched))
}
