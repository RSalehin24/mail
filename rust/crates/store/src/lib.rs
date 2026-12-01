//! Mail storage: a SQLite index plus one immutable file per message.
//!
//! The durability rule (docs/plan/02-ARCHITECTURE.md section 4.3): a message counts as accepted
//! only after its file and its index row are both on disk. A file without a row was never
//! acknowledged; startup repair moves it to `quarantine/` (never deletes it) and the sender
//! retries.

mod accounts;
mod error;
mod files;
mod messages;
mod quarantine;
mod schema;
mod store;

pub use accounts::{AccountId, Folder, FolderId, SPECIAL_FOLDERS};
pub use error::StoreError;
pub use messages::{Flags, Message, NewMessage, Uid};
pub use quarantine::{Quarantined, Restored};
pub use store::{RepairReport, Store};

#[cfg(test)]
mod tests;
