//! Mail storage: a SQLite index plus one immutable file per message.
//!
//! The durability rule (docs/plan/02-ARCHITECTURE.md section 4.3): a message counts as accepted
//! only after its file and its index row are both on disk. A file without a row was never
//! acknowledged; startup repair moves it to `quarantine/` (never deletes it) and the sender
//! retries.

mod accounts;
mod admin;
mod backups;
mod dns_automation;
mod domains;
mod error;
mod files;
mod folders;
mod forwarding;
mod forwarding_admin;
mod label_rules;
mod mailbox_ops;
mod mailboxes;
mod messages;
mod monitoring;
mod outbound;
mod quarantine;
mod recipients;
mod recovery;
mod relay;
mod reserve;
mod schema;
mod sign_in;
mod site;
mod snapshot;
mod store;
mod two_step;
mod webmail;
mod webmail_uploads;

pub use accounts::AccountId;
pub use admin::{Admin, Expiring, Initialization};
pub use backups::{BackupRun, SnapshotRow};
pub use dns_automation::{CreatedRecord, DomainSetup, SavedDnsProvider};
pub use domains::DomainRow;
pub use error::StoreError;
pub use folders::{Folder, FolderId, SPECIAL_FOLDERS};
pub use forwarding::Forwarding;
pub use forwarding_admin::{RuleChange, RuleRow};
pub use mailboxes::{Mailbox, NewMailbox, Operation, Outcome};
pub use messages::{Flags, Message, NewMessage, Uid};
pub use monitoring::{AlertEvent, EVENT_RETENTION_SECONDS, Event, PendingAlert, QueueHealth};
pub use outbound::{Due, NewOutbound, Outbound, OutboundId};
pub use quarantine::{Quarantined, Restored};
pub use recovery::{Deletion, RecoveryPolicy, RecoveryRecord};
pub use relay::{RelayChange, RelayTest, SavedRelay, TestPage};
pub use sign_in::{
    Answer, BudgetLimits, Challenge, ChallengePurpose, Factor, RecentSession, Reservation, Session,
    TotpReplacement,
};
pub use site::{BackupSettings, SiteSettings};
pub use snapshot::{DATABASE_FILE, referenced_files, snapshot_database};
pub use store::{RepairReport, Store};
pub use two_step::{AppPassword, TwoStep, secret_hash};
pub use webmail::{FolderCounts, IndexEntry, Listed, Page, SearchText, WebmailSession};
pub use webmail_uploads::Upload;

#[cfg(test)]
mod backup_catalog_tests;
#[cfg(test)]
mod dns_automation_tests;
#[cfg(test)]
mod domain_tests;
#[cfg(test)]
mod folder_tests;
#[cfg(test)]
mod forwarding_admin_tests;
#[cfg(test)]
mod mailbox_tests;
#[cfg(test)]
mod monitoring_tests;
#[cfg(test)]
mod outbound_tests;
#[cfg(test)]
mod recovery_archive_tests;
#[cfg(test)]
mod recovery_tests;
#[cfg(test)]
mod relay_tests;
#[cfg(test)]
mod sign_in_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod webmail_tests;
