//! Producing one message of a `FETCH`, and marking it read when the items ask for that.

use imap_types::core::Vec1;
use imap_types::fetch::MessageDataItemName;
use imap_types::response::{Data, Response};
use mailadmin_store::{Flags, Store, StoreError};

use crate::fetch::{self, Subject};
use crate::respond::data;
use crate::view::{Picked, View};

/// The response for one message; nothing if it has been removed by someone else.
pub(crate) fn one(
    view: &mut View,
    store: &mut Store,
    (picked, names): (Picked, &[MessageDataItemName<'static>]),
) -> Result<Vec<Response<'static>>, StoreError> {
    let messages = store.messages(view.folder)?;
    let Ok(at) = messages.binary_search_by_key(&picked.uid, |message| message.uid) else {
        return Ok(Vec::new());
    };
    let (Some(stored), Some(marks)) = (messages.get(at), view.marks(picked).cloned()) else {
        return Ok(Vec::new());
    };
    let raw = if fetch::reads_message(names) {
        Some(store.read(view.folder, picked.uid)?)
    } else {
        None
    };
    let mut marks = marks;
    let mut names = names.to_vec();
    let unread = !marks.flags.contains(Flags::SEEN);
    if unread && !view.read_only && fetch::marks_seen(&names) {
        marks.flags = marks.flags.with(Flags::SEEN);
        store.set_flags(view.folder, picked.uid, marks.flags)?;
        view.set_marks(picked, marks.clone());
        // The client is told the new flags together with the data.
        if !names.contains(&MessageDataItemName::Flags) {
            names.push(MessageDataItemName::Flags);
        }
    }
    let subject = Subject {
        stored,
        marks: &marks,
        raw: raw.as_deref(),
    };
    let Ok(items) = Vec1::try_from(fetch::items(&names, &subject)) else {
        return Ok(Vec::new());
    };
    Ok(vec![data(Data::Fetch {
        seq: picked.sequence,
        items,
    })])
}
